//! Windows 11 style colors that follow the taskbar light/dark mode and the user's accent color.

use super::gdip::Color;
use std::cell::RefCell;

#[derive(Clone, Debug)]
pub struct FluentTheme {
    pub is_light: bool,
    pub high_contrast: bool,
    pub background: Color,
    pub footer: Color,
    pub divider: Color,
    pub window_stroke: Color,
    pub card: Color,
    pub card_stroke: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_tertiary: Color,
    pub text_disabled: Color,
    pub accent: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub accent_disabled: Color,
    pub text_on_accent: Color,
    pub text_on_accent_disabled: Color,
    pub control_fill: Color,
    pub control_stroke: Color,
    pub segment_selected: Color,
    pub battery: Color,
    pub low: Color,
    pub charging: Color,
    pub grid_line: Color,
    pub axis_line: Color,
    pub tooltip: Color,
    pub tooltip_stroke: Color,
    window_system: Color,
    highlight: Color,
}

thread_local! {
    static CURRENT: RefCell<Option<FluentTheme>> = const { RefCell::new(None) };
    static PREFERENCE: RefCell<String> = RefCell::new("auto".into());
}

/// The cached theme; re-read after `refresh` or a preference change.
pub fn current() -> FluentTheme {
    CURRENT.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| {
                let preference = PREFERENCE.with(|p| p.borrow().clone());
                if high_contrast() {
                    create_high_contrast()
                } else {
                    let light = preference == "light" || (preference != "dark" && is_system_light());
                    create(light, None)
                }
            })
            .clone()
    })
}

pub fn refresh() {
    CURRENT.with(|c| *c.borrow_mut() = None);
}

/// "auto" follows Windows, "light" and "dark" fix the mode.
pub fn set_preference(value: &str) {
    let value = if value == "light" || value == "dark" { value } else { "auto" };
    PREFERENCE.with(|p| *p.borrow_mut() = value.to_string());
    refresh();
}

pub fn is_system_light() -> bool {
    super::registry_dword("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize", "SystemUsesLightTheme") == Some(1)
}

pub fn high_contrast() -> bool {
    use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETHIGHCONTRAST};
    let mut info: HIGHCONTRASTW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<HIGHCONTRASTW>() as u32;
    let ok = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, info.cbSize, &mut info as *mut _ as *mut _, 0) } != 0;
    ok && info.dwFlags & HCF_HIGHCONTRASTON != 0
}

fn sys_color(index: i32) -> Color {
    let value = unsafe { windows_sys::Win32::Graphics::Gdi::GetSysColor(index) };
    Color::rgb((value & 0xFF) as u8, ((value >> 8) & 0xFF) as u8, ((value >> 16) & 0xFF) as u8)
}

pub fn create(light: bool, accent_override: Option<Color>) -> FluentTheme {
    let c = Color::rgb;
    let mut t = if light {
        FluentTheme {
            is_light: true,
            high_contrast: false,
            background: c(249, 249, 249),
            footer: c(240, 240, 240),
            divider: c(229, 229, 229),
            window_stroke: c(214, 214, 214),
            card: c(255, 255, 255),
            card_stroke: c(232, 232, 232),
            text_primary: c(27, 27, 27),
            text_secondary: c(96, 96, 96),
            text_tertiary: c(112, 112, 112),
            text_disabled: c(160, 160, 160),
            control_fill: c(240, 240, 240),
            control_stroke: c(229, 229, 229),
            segment_selected: c(255, 255, 255),
            battery: c(16, 137, 62),
            low: c(192, 79, 0),
            charging: c(16, 124, 16),
            grid_line: c(238, 238, 238),
            axis_line: c(214, 214, 214),
            tooltip: c(255, 255, 255),
            tooltip_stroke: c(214, 214, 214),
            accent_disabled: c(200, 200, 200),
            text_on_accent_disabled: c(255, 255, 255),
            accent: Color::BLACK,
            accent_hover: Color::BLACK,
            accent_pressed: Color::BLACK,
            text_on_accent: Color::WHITE,
            window_system: Color::WHITE,
            highlight: Color::BLACK,
        }
    } else {
        FluentTheme {
            is_light: false,
            high_contrast: false,
            background: c(43, 43, 43),
            footer: c(32, 32, 32),
            divider: c(29, 29, 29),
            window_stroke: c(70, 70, 70),
            card: c(50, 50, 50),
            card_stroke: c(36, 36, 36),
            text_primary: c(255, 255, 255),
            text_secondary: c(200, 200, 200),
            text_tertiary: c(158, 158, 158),
            text_disabled: c(116, 116, 116),
            control_fill: c(38, 38, 38),
            control_stroke: c(30, 30, 30),
            segment_selected: c(66, 66, 66),
            battery: c(76, 227, 138),
            low: c(255, 159, 87),
            charging: c(108, 203, 95),
            grid_line: c(60, 60, 60),
            axis_line: c(82, 82, 82),
            tooltip: c(44, 44, 44),
            tooltip_stroke: c(78, 78, 78),
            accent_disabled: c(70, 70, 70),
            text_on_accent_disabled: c(150, 150, 150),
            accent: Color::BLACK,
            accent_hover: Color::BLACK,
            accent_pressed: Color::BLACK,
            text_on_accent: Color::WHITE,
            window_system: Color::WHITE,
            highlight: Color::BLACK,
        }
    };
    t.accent = accent_override.unwrap_or_else(|| read_accent(light));
    t.accent_hover = blend(t.accent, t.footer, 0.9);
    t.accent_pressed = blend(t.accent, t.footer, 0.8);
    t.text_on_accent = if contrast(t.accent, Color::WHITE) >= contrast(t.accent, Color::BLACK) { Color::WHITE } else { Color::BLACK };
    t
}

/// High contrast: every role maps to a system color so the user's contrast theme is honored.
fn create_high_contrast() -> FluentTheme {
    use windows_sys::Win32::Graphics::Gdi::{COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT};
    let window = sys_color(COLOR_WINDOW);
    let text = sys_color(COLOR_WINDOWTEXT);
    let gray = sys_color(COLOR_GRAYTEXT);
    let highlight = sys_color(COLOR_HIGHLIGHT);
    FluentTheme {
        is_light: luminance(window) > 0.5,
        high_contrast: true,
        background: window,
        footer: window,
        card: window,
        control_fill: window,
        segment_selected: window,
        tooltip: window,
        divider: text,
        window_stroke: text,
        card_stroke: text,
        control_stroke: text,
        axis_line: text,
        tooltip_stroke: text,
        text_primary: text,
        text_secondary: text,
        text_tertiary: text,
        text_disabled: gray,
        grid_line: gray,
        accent: highlight,
        accent_hover: highlight,
        accent_pressed: highlight,
        text_on_accent: sys_color(COLOR_HIGHLIGHTTEXT),
        accent_disabled: gray,
        text_on_accent_disabled: window,
        battery: highlight,
        low: highlight,
        charging: highlight,
        window_system: window,
        highlight,
    }
}

impl FluentTheme {
    /// Hover and pressed fills relative to the surface below, like Windows 11 subtle fills.
    pub fn hover_on(&self, surface: Color) -> Color {
        if self.high_contrast && surface == self.window_system {
            return self.highlight;
        }
        if self.is_light {
            blend(Color::BLACK, surface, 0.06)
        } else {
            blend(Color::WHITE, surface, 0.08)
        }
    }

    pub fn pressed_on(&self, surface: Color) -> Color {
        if self.high_contrast && surface == self.window_system {
            return self.highlight;
        }
        if self.is_light {
            blend(Color::BLACK, surface, 0.035)
        } else {
            blend(Color::WHITE, surface, 0.05)
        }
    }
}

/// Windows 11 uses a darker accent step on light surfaces and a lighter one on dark surfaces.
fn read_accent(light: bool) -> Color {
    if let Some(palette) = super::registry_binary("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent", "AccentPalette") {
        if palette.len() >= 32 {
            let index = if light { 4 } else { 1 };
            return Color::rgb(palette[index * 4], palette[index * 4 + 1], palette[index * 4 + 2]);
        }
    }
    if let Some(abgr) = super::registry_dword("Software\\Microsoft\\Windows\\DWM", "AccentColor") {
        let accent = Color::rgb((abgr & 0xFF) as u8, ((abgr >> 8) & 0xFF) as u8, ((abgr >> 16) & 0xFF) as u8);
        return if light { blend(Color::BLACK, accent, 0.15) } else { blend(Color::WHITE, accent, 0.35) };
    }
    if light {
        Color::rgb(0, 95, 184)
    } else {
        Color::rgb(96, 205, 255)
    }
}

/// `Math.Round` (banker's rounding) of a channel blend, like the C# helper.
pub fn blend(top: Color, bottom: Color, opacity: f32) -> Color {
    let mix = |t: u8, b: u8| -> u8 {
        let v = t as f32 * opacity + b as f32 * (1.0 - opacity);
        let r = v.round();
        let r = if (v - v.trunc() - 0.5).abs() < f32::EPSILON && r % 2.0 != 0.0 { r - 1.0 } else { r };
        r.clamp(0.0, 255.0) as u8
    };
    Color::rgb(mix(top.r, bottom.r), mix(top.g, bottom.g), mix(top.b, bottom.b))
}

fn luminance(color: Color) -> f64 {
    let channel = |value: u8| {
        let c = value as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color.r) + 0.7152 * channel(color.g) + 0.0722 * channel(color.b)
}

pub fn contrast(a: Color, b: Color) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Font faces, chosen the same way as the C# FluentFonts helper.
pub mod fonts {
    use super::super::gdip::font_installed;

    pub fn first(families: &[&'static str]) -> &'static str {
        families.iter().copied().find(|f| font_installed(f)).unwrap_or(families[families.len() - 1])
    }
    /// Japanese UI text. Segoe UI links to Meiryo UI first, so name the Windows 10/11 Japanese UI face.
    pub fn text() -> &'static str {
        first(&["Yu Gothic UI", "Segoe UI"])
    }
    pub fn text_semibold() -> &'static str {
        first(&["Yu Gothic UI Semibold", "Segoe UI Semibold", "Segoe UI"])
    }
    pub fn title() -> &'static str {
        first(&["Segoe UI Semibold", "Segoe UI"])
    }
    pub fn display() -> &'static str {
        first(&["Segoe UI Variable Display Semib", "Segoe UI Semibold", "Segoe UI"])
    }
    pub fn icons() -> Option<&'static str> {
        ["Segoe Fluent Icons", "Segoe MDL2 Assets"].into_iter().find(|f| font_installed(f))
    }
}

pub mod glyphs {
    pub const REFRESH: &str = "\u{E72C}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const CLOSE: &str = "\u{E8BB}";
    pub const BOLT: &str = "\u{E945}";
    pub const WARNING: &str = "\u{E7BA}";
}

/// Fixes the theme for preview tests, independent of the Windows setting.
#[cfg(test)]
pub fn override_for_tests(light: bool, accent: Color) {
    CURRENT.with(|c| *c.borrow_mut() = Some(create(light, Some(accent))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preference_overrides_windows() {
        if high_contrast() {
            return;
        }
        set_preference("dark");
        assert!(!current().is_light);
        set_preference("light");
        assert!(current().is_light);
        set_preference("auto");
        assert_eq!(current().is_light, is_system_light());
        set_preference("unexpected");
        assert_eq!(PREFERENCE.with(|p| p.borrow().clone()), "auto");
    }
}
