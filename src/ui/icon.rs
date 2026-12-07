//! The battery percentage drawn as the notification-area icon.

use super::gdip::*;
use windows_sys::Win32::Graphics::GdiPlus::{FontStyleBold, FontStyleRegular};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, HICON, SM_CXSMICON};

pub fn create(percent: Option<i32>, preference: &str, charging: bool, weight: &str) -> HICON {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    create_at_size(percent, preference, charging, weight, size, super::theme::is_system_light())
}

pub fn create_at_size(percent: Option<i32>, preference: &str, charging: bool, weight: &str, size: i32, light_taskbar: bool) -> HICON {
    let s = size as f32;
    let show_charging = charging && percent.is_some();
    let marker_height = (s * 0.05).round().max(1.0);
    // Preserve the established glyph size, independently of the charging marker's height.
    let digit_height = s - (s * 0.15).round().max(3.0) - (s * 0.05).round().max(1.0) - 1.0;
    let mut color = foreground(preference, light_taskbar);
    match percent {
        None => color = if light_taskbar { Color::rgb(118, 118, 118) } else { Color::rgb(150, 150, 150) },
        // Orange tuned per taskbar so the low-battery state keeps its contrast on light taskbars too.
        Some(p) if p <= 20 && !charging => color = if light_taskbar { Color::rgb(192, 79, 0) } else { Color::rgb(255, 159, 87) },
        _ => {}
    }
    let bitmap = Bitmap::argb(size, size);
    {
        let g = Graphics::from_bitmap(&bitmap);
        g.clear(Color::TRANSPARENT);
        g.text_hint_antialias_grid_fit();
        g.antialias(true);
        let label = percent.map(|p| p.to_string()).unwrap_or_else(|| "--".into());
        let (family_name, style) = digit_family(weight);
        if let Some(family) = FontFamily::new(family_name).or_else(FontFamily::sans_serif) {
            let path = Path::new();
            path.add_string(&label, &family, style, 15.0);
            let bounds = path.bounds();
            if bounds.Width > 0.0 && bounds.Height > 0.0 {
                let scale_x = (s - 1.0) / bounds.Width;
                let scale_y = digit_height / bounds.Height;
                // Fill the icon height; condensed digits keep both 17 and 100 legible at tray size.
                let scale = scale_x.min(scale_y);
                let sx = scale;
                let sy = if percent.is_some() { scale_y } else { scale };
                let top = (s - bounds.Height * sy) / 2.0;
                path.place(bounds, sx, sy, (s - bounds.Width * sx) / 2.0, top);
                g.fill_path(&Brush::solid(color), &path);
            }
        }
        if show_charging {
            let width = ((s * 0.45).round() as i32 * 2).max(2);
            let left = (size - width) / 2;
            let height = marker_height as i32;
            let top = size - height;
            let marker = if light_taskbar { Color::rgb(16, 124, 16) } else { Color::rgb(108, 203, 95) };
            g.antialias(false);
            g.fill_rect(marker, left as f32, top as f32, width as f32, height as f32);
        }
    }
    bitmap.hicon()
}

/// Bahnschrift SemiCondensed (Windows 10 1709+) keeps "100" legible at 16px without distorting the digits.
pub fn digit_family(weight: &str) -> (&'static str, i32) {
    use super::theme::fonts::first;
    if font_installed("Bahnschrift SemiCondensed") {
        if weight == "bold" {
            return ("Bahnschrift SemiCondensed", FontStyleBold);
        }
        if weight == "light" {
            return ("Bahnschrift SemiCondensed", FontStyleRegular);
        }
        if font_installed("Bahnschrift SemiBold SemiConden") {
            return ("Bahnschrift SemiBold SemiConden", FontStyleRegular);
        }
        return ("Bahnschrift SemiCondensed", FontStyleRegular);
    }
    let style = if weight == "bold" { FontStyleBold } else { FontStyleRegular };
    if weight == "normal" {
        (first(&["Segoe UI Semibold", "Segoe UI"]), style)
    } else {
        (first(&["Segoe UI", "Arial"]), style)
    }
}

fn foreground(preference: &str, light_taskbar: bool) -> Color {
    match preference {
        "green" => {
            if light_taskbar {
                Color::rgb(16, 137, 62)
            } else {
                Color::rgb(76, 227, 138)
            }
        }
        "white" => Color::WHITE,
        "black" => Color::rgb(27, 27, 27),
        _ => {
            if light_taskbar {
                Color::rgb(27, 27, 27)
            } else {
                Color::WHITE
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};

    /// Reads an icon's color bitmap as top-down ARGB pixels.
    pub fn pixels(icon: HICON) -> (i32, i32, Vec<u32>) {
        unsafe {
            let mut info: ICONINFO = std::mem::zeroed();
            assert!(GetIconInfo(icon, &mut info) != 0);
            let mut bitmap: BITMAP = std::mem::zeroed();
            GetObjectW(info.hbmColor as HGDIOBJ, std::mem::size_of::<BITMAP>() as i32, &mut bitmap as *mut _ as *mut _);
            let (w, h) = (bitmap.bmWidth, bitmap.bmHeight);
            let mut header: BITMAPINFO = std::mem::zeroed();
            header.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            header.bmiHeader.biWidth = w;
            header.bmiHeader.biHeight = -h;
            header.bmiHeader.biPlanes = 1;
            header.bmiHeader.biBitCount = 32;
            header.bmiHeader.biCompression = BI_RGB;
            let mut data = vec![0u32; (w * h) as usize];
            let dc = GetDC(std::ptr::null_mut());
            GetDIBits(dc, info.hbmColor, 0, h as u32, data.as_mut_ptr() as *mut _, &mut header, DIB_RGB_COLORS);
            ReleaseDC(std::ptr::null_mut(), dc);
            DeleteObject(info.hbmColor as HGDIOBJ);
            DeleteObject(info.hbmMask as HGDIOBJ);
            (w, h, data)
        }
    }

    fn render(percent: Option<i32>, preference: &str, charging: bool, size: i32) -> (i32, i32, Vec<u32>) {
        let icon = create_at_size(percent, preference, charging, "normal", size, true);
        assert!(!icon.is_null(), "icon handle");
        let result = pixels(icon);
        unsafe { DestroyIcon(icon) };
        result
    }

    #[test]
    fn every_state_is_visible_on_a_transparent_background() {
        let _guard = crate::ui::test_lock();
        let _gdiplus = Startup::new().unwrap();
        for value in [None, Some(0), Some(17), Some(100)] {
            for preference in ["auto", "white", "black", "green"] {
                for charging in [false, true] {
                    let icon = create(value, preference, charging, "normal");
                    let (w, h, data) = pixels(icon);
                    unsafe { DestroyIcon(icon) };
                    assert!(w >= 16 && h >= 16, "usable dimensions");
                    let visible = data.iter().filter(|p| *p >> 24 > 0).count();
                    assert!(visible > 3, "nonblank icon for {value:?} {preference} {charging}");
                    assert!(visible < (w * h) as usize, "transparent background");
                }
            }
        }
    }

    #[test]
    fn repeated_replacement_does_not_leak_handles() {
        let _guard = crate::ui::test_lock();
        let _gdiplus = Startup::new().unwrap();
        let process = unsafe { GetCurrentProcess() };
        let gdi = unsafe { GetGuiResources(process, GR_GDIOBJECTS) } as i32;
        let user = unsafe { GetGuiResources(process, GR_USEROBJECTS) } as i32;
        let values = [None, Some(0), Some(17), Some(100)];
        let preferences = ["auto", "white", "black", "green"];
        for i in 0..500 {
            let icon = create(values[i % 4], preferences[i % 4], i % 2 == 0, "normal");
            assert!(!icon.is_null());
            unsafe { DestroyIcon(icon) };
        }
        let gdi_delta = unsafe { GetGuiResources(process, GR_GDIOBJECTS) } as i32 - gdi;
        let user_delta = unsafe { GetGuiResources(process, GR_USEROBJECTS) } as i32 - user;
        assert!(gdi_delta <= 10, "GDI delta {gdi_delta}");
        assert!(user_delta <= 10, "USER delta {user_delta}");
    }

    #[test]
    fn charging_keeps_every_digit_pixel() {
        let _guard = crate::ui::test_lock();
        let _gdiplus = Startup::new().unwrap();
        for size in [16, 20, 24, 32] {
            let (w, h, idle) = render(Some(39), "auto", false, size);
            let (_, _, charging) = render(Some(39), "auto", true, size);
            let ink_rows: Vec<i32> = (0..h).filter(|y| (0..w).any(|x| idle[(y * w + x) as usize] >> 24 > 0)).collect();
            let (top, bottom) = (*ink_rows.first().expect("visible digits"), *ink_rows.last().unwrap());
            assert!((((top + bottom + 1) as f32) / 2.0 - size as f32 / 2.0).abs() <= 0.5, "digits centered at {size}px");
            for y in 0..=bottom {
                for x in 0..w {
                    let i = (y * w + x) as usize;
                    assert_eq!(idle[i], charging[i], "digit pixel ({x},{y}) at {size}px");
                }
            }
            let marker = (bottom + 1..h).find(|y| (0..w).any(|x| charging[(y * w + x) as usize] >> 24 > 0));
            let marker = marker.expect("charging marker");
            assert!(marker > bottom + 1, "a transparent row separates digits and marker at {size}px");
        }
    }
}
