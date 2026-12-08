//! The details flyout: device name, battery level, and the 24-hour / 7-day chart.
//! Layout values are in 96-DPI pixels and scaled to the system DPI, as in the C# version.

use super::gdip::{self, fill_rounded, point, stroke_rounded, Brush, Color, Font, FontFamily, Graphics, Path, Pen};
use super::theme::{self, blend, fonts, glyphs, FluentTheme};
use super::{align, draw_text, measure_text, rect as irect, GdiFont};
use crate::history::{self, BatteryHistory, BatterySample};
use crate::model::BatteryReading;
use crate::native::wide;
use chrono::{DateTime, Duration, Local, NaiveTime, TimeZone, Timelike, Utc};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::{FontStyleRegular, PointF, RectF};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const LOGICAL_WIDTH: i32 = 376;
const LOGICAL_HEIGHT: i32 = 412;
const PAD: i32 = 20;
const FOOTER_TOP: i32 = 348;
const CARD: (i32, i32, i32, i32) = (16, 140, LOGICAL_WIDTH - 32, 168);
const SEGMENT: (i32, i32, i32, i32) = (LOGICAL_WIDTH - 28 - 108, 148, 108, 28);
const PLOT: (i32, i32, i32, i32) = (66, 192, LOGICAL_WIDTH - 66 - 32, 82);

/// Commands the popup sends to its owner window as WM_COMMAND.
pub const CMD_REFRESH: usize = 0x101;
pub const CMD_SETTINGS: usize = 0x102;

const ID_DAY: usize = 0x201;
const ID_WEEK: usize = 0x202;
const ID_REFRESH: usize = 0x203;
const ID_SETTINGS: usize = 0x204;
const ID_CLOSE: usize = 0x205;

#[derive(Clone, Copy, PartialEq)]
enum ButtonKind {
    Accent,
    Subtle,
    Segment,
}

struct ButtonSpec {
    id: usize,
    kind: ButtonKind,
    glyph: Option<&'static str>,
    show_text: bool,
    bounds: (i32, i32, i32, i32),
}

const BUTTONS: [ButtonSpec; 5] = [
    ButtonSpec { id: ID_DAY, kind: ButtonKind::Segment, glyph: None, show_text: true, bounds: (SEGMENT.0 + 2, SEGMENT.1 + 2, 52, 24) },
    ButtonSpec { id: ID_WEEK, kind: ButtonKind::Segment, glyph: None, show_text: true, bounds: (SEGMENT.0 + 54, SEGMENT.1 + 2, 52, 24) },
    ButtonSpec {
        id: ID_REFRESH,
        kind: ButtonKind::Accent,
        glyph: Some(glyphs::REFRESH),
        show_text: true,
        bounds: (PAD, FOOTER_TOP + 16, 148, 32),
    },
    ButtonSpec {
        id: ID_SETTINGS,
        kind: ButtonKind::Subtle,
        glyph: Some(glyphs::SETTINGS),
        show_text: false,
        bounds: (LOGICAL_WIDTH - PAD - 76, FOOTER_TOP + 16, 36, 32),
    },
    ButtonSpec {
        id: ID_CLOSE,
        kind: ButtonKind::Subtle,
        glyph: Some(glyphs::CLOSE),
        show_text: false,
        bounds: (LOGICAL_WIDTH - PAD - 36, FOOTER_TOP + 16, 36, 32),
    },
];

/// Everything needed to draw the flyout, independent of its window (also used by --capture).
pub struct View {
    scale: f32,
    name_font: GdiFont,
    name_cjk_font: GdiFont,
    text_font: GdiFont,
    small_font: GdiFont,
    title_font: GdiFont,
    hero_text_font: GdiFont,
    button_font: GdiFont,
    status_glyph_font: Option<Font>,
    button_glyph_font: Option<Font>,
    display_family: &'static str,
    pub reading: Option<BatteryReading>,
    pub refreshing: bool,
    pub poll_seconds: i32,
    pub week: bool,
    pub hover_x: Option<i32>,
    pub rounded_by_dwm: bool,
    pub history: Option<Rc<RefCell<BatteryHistory>>>,
    pub clock: Box<dyn Fn() -> DateTime<Utc>>,
}

impl View {
    pub fn new(scale: f32) -> View {
        let icons = fonts::icons();
        View {
            scale,
            name_font: GdiFont::new(fonts::title(), 15.0 * scale),
            name_cjk_font: GdiFont::new(fonts::text_semibold(), 15.0 * scale),
            text_font: GdiFont::new(fonts::text(), 12.0 * scale),
            small_font: GdiFont::new(fonts::text(), 11.0 * scale),
            title_font: GdiFont::new(fonts::text_semibold(), 13.0 * scale),
            hero_text_font: GdiFont::new(fonts::text_semibold(), 24.0 * scale),
            button_font: GdiFont::new(fonts::text(), 13.0 * scale),
            status_glyph_font: icons.and_then(|f| Font::pixels(f, 12.0 * scale)),
            button_glyph_font: icons.and_then(|f| Font::pixels(f, 14.0 * scale)),
            display_family: fonts::display(),
            reading: None,
            refreshing: false,
            poll_seconds: 60,
            week: false,
            hover_x: None,
            rounded_by_dwm: false,
            history: None,
            clock: Box::new(Utc::now),
        }
    }

    fn s(&self, value: f32) -> i32 {
        (value * self.scale).round() as i32
    }
    fn sf(&self, value: f32) -> f32 {
        self.s(value) as f32
    }
    fn r(&self, b: (i32, i32, i32, i32)) -> RECT {
        irect(self.s(b.0 as f32), self.s(b.1 as f32), self.s(b.2 as f32), self.s(b.3 as f32))
    }
    pub fn width(&self) -> i32 {
        self.s(LOGICAL_WIDTH as f32)
    }
    pub fn height(&self) -> i32 {
        self.s(LOGICAL_HEIGHT as f32)
    }
    fn range(&self) -> Duration {
        if self.week {
            Duration::days(7)
        } else {
            Duration::days(1)
        }
    }

    fn connected(&self) -> bool {
        self.reading.as_ref().is_some_and(|r| r.connected)
    }
    fn valid(&self) -> bool {
        self.connected() && self.reading.as_ref().unwrap().percentage.is_some()
    }
    fn charging(&self) -> bool {
        self.connected() && self.reading.as_ref().unwrap().is_charging == Some(true)
    }
    fn low(&self) -> bool {
        self.valid() && self.reading.as_ref().unwrap().percentage.unwrap() <= 20 && !self.charging()
    }
    fn coarse(&self) -> bool {
        self.connected() && {
            let r = self.reading.as_ref().unwrap();
            r.percentage.is_none() && r.battery_level_text.as_deref().is_some_and(|t| !t.is_empty())
        }
    }

    /// Draws the whole flyout. `with_buttons` also draws the buttons (for previews).
    pub fn paint(&self, hdc: HDC, with_buttons: bool) {
        let theme = theme::current();
        let width = self.width();
        let height = self.height();
        let g = Graphics::from_hdc(hdc);
        g.clear(theme.background);
        g.antialias(true);
        g.text_hint_antialias_grid_fit();
        let footer_top = self.sf(FOOTER_TOP as f32);
        g.fill_rect(theme.footer, 0.0, footer_top, width as f32, height as f32 - footer_top);
        g.draw_line(theme.divider, 1.0, 0.0, footer_top, width as f32, footer_top);
        if !self.rounded_by_dwm {
            g.draw_rect(theme.window_stroke, 0.0, 0.0, (width - 1) as f32, (height - 1) as f32);
        }
        self.draw_header(&g, &theme);
        self.draw_hero(&g, &theme);
        self.draw_chart(&g, &theme);
        if let Some(reading) = &self.reading {
            let meta = format!("{} に更新 · {} 秒ごとに確認", reading.timestamp.format("%-H:%M:%S"), self.poll_seconds);
            self.text(&g, &meta, &self.text_font, theme.text_tertiary, self.r((PAD, 318, LOGICAL_WIDTH - PAD * 2, 20)), align::VCENTER);
        }
        if with_buttons {
            for spec in &BUTTONS {
                let bounds = self.r(spec.bounds);
                let state =
                    ButtonState { hover: false, pressed: false, focused: false, enabled: spec.id != ID_REFRESH || !self.refreshing };
                self.draw_button(&g, &theme, spec, bounds, state);
            }
        }
    }

    fn text(&self, g: &Graphics, text: &str, font: &GdiFont, color: Color, bounds: RECT, flags: u32) {
        g.with_hdc(|hdc| draw_text(hdc, text, font, color, bounds, flags));
    }

    fn measure(&self, g: &Graphics, text: &str, font: &GdiFont) -> (i32, i32) {
        g.with_hdc(|hdc| measure_text(hdc, text, font))
    }

    fn draw_header(&self, g: &Graphics, theme: &FluentTheme) {
        let device = self.reading.as_ref().map(|r| r.device_name.as_str()).filter(|n| !n.trim().is_empty()).unwrap_or("マウス");
        // Segoe UI links Japanese to Meiryo UI Regular; names with Japanese use the Japanese semibold face.
        let font = if device.chars().any(|c| c >= '\u{3000}') { &self.name_cjk_font } else { &self.name_font };
        self.text(g, device, font, theme.text_primary, self.r((PAD, 14, LOGICAL_WIDTH - PAD * 2, 26)), align::VCENTER);

        let line = self.r((PAD, 42, LOGICAL_WIDTH - PAD * 2, 20));
        let mut x = line.left;
        let Some(reading) = &self.reading else {
            self.run(g, &mut x, line, "確認中…", theme.text_secondary);
            return;
        };
        if !self.connected() {
            let text = if reading.connection.is_empty() { "未接続" } else { &reading.connection };
            self.run(g, &mut x, line, text, theme.text_secondary);
            return;
        }
        if !reading.connection.is_empty() {
            self.run(g, &mut x, line, &reading.connection, theme.text_secondary);
        }
        if self.charging() {
            if x > line.left {
                self.run(g, &mut x, line, "  ·  ", theme.text_tertiary);
            }
            self.glyph_run(g, &mut x, line, glyphs::BOLT, theme.charging);
            self.run(g, &mut x, line, "充電中", theme.text_secondary);
        } else if self.low() {
            if x > line.left {
                self.run(g, &mut x, line, "  ·  ", theme.text_tertiary);
            }
            self.glyph_run(g, &mut x, line, glyphs::WARNING, theme.low);
            self.run(g, &mut x, line, "残量わずか", theme.text_secondary);
        } else if x == line.left {
            self.run(g, &mut x, line, "接続中", theme.text_secondary);
        }
        if reading.is_approximate {
            self.run(g, &mut x, line, "  ·  推定値", theme.text_tertiary);
        }
    }

    fn run(&self, g: &Graphics, x: &mut i32, line: RECT, text: &str, color: Color) {
        if *x >= line.right {
            return;
        }
        let (w, _) = self.measure(g, text, &self.text_font);
        self.text(
            g,
            text,
            &self.text_font,
            color,
            RECT { left: *x, top: line.top, right: line.right, bottom: line.bottom },
            align::VCENTER,
        );
        *x += w;
    }

    fn glyph_run(&self, g: &Graphics, x: &mut i32, line: RECT, glyph: &str, color: Color) {
        let Some(font) = &self.status_glyph_font else { return };
        if *x >= line.right {
            return;
        }
        let size = self.s(14.0);
        let top = line.top + (line.bottom - line.top - size) / 2;
        g.draw_glyph(glyph, font, color, gdip::rect(*x as f32, top as f32, size as f32, size as f32));
        *x += size + self.s(4.0);
    }

    fn draw_hero(&self, g: &Graphics, theme: &FluentTheme) {
        let top = 74;
        let reading = self.reading.as_ref();
        if self.valid() {
            if let Some(family) = FontFamily::new(self.display_family).or_else(FontFamily::sans_serif) {
                let percentage = reading.unwrap().percentage.unwrap();
                let digits = Path::new();
                digits.add_string(&percentage.to_string(), &family, FontStyleRegular, 100.0);
                let bounds = digits.bounds();
                let height = self.sf(50.0);
                let k = height / bounds.Height.max(1.0);
                digits.place(bounds, k, k, self.sf(PAD as f32), self.sf(top as f32));
                g.fill_path(&Brush::solid(theme.text_primary), &digits);

                let percent = Path::new();
                percent.add_string("%", &family, FontStyleRegular, 100.0);
                let percent_bounds = percent.bounds();
                let percent_height = self.sf(22.0);
                let pk = percent_height / percent_bounds.Height.max(1.0);
                percent.place(
                    percent_bounds,
                    pk,
                    pk,
                    self.sf(PAD as f32) + bounds.Width * k + self.sf(6.0),
                    self.sf(top as f32) + height - percent_height,
                );
                g.fill_path(&Brush::solid(theme.text_secondary), &percent);
            }
        } else if let Some(level) = reading.filter(|r| r.connected).and_then(|r| r.battery_level_text.as_deref()).filter(|t| !t.is_empty())
        {
            self.text(g, level, &self.hero_text_font, theme.text_primary, self.r((PAD, top + 6, 250, 40)), align::VCENTER);
        } else if reading.is_none() {
            self.text(g, "確認中…", &self.hero_text_font, theme.text_secondary, self.r((PAD, top + 6, 250, 40)), align::VCENTER);
        } else {
            self.text(g, "取得できません", &self.hero_text_font, theme.text_secondary, self.r((PAD, top, 250, 36)), align::VCENTER);
            self.text(
                g,
                "マウスを動かしてから「今すぐ更新」を押してください",
                &self.text_font,
                theme.text_tertiary,
                self.r((PAD, top + 36, 260, 20)),
                align::VCENTER,
            );
        }
        self.draw_battery(
            g,
            theme,
            gdip::rect(self.sf((LOGICAL_WIDTH - PAD - 62) as f32), self.sf((top + 12) as f32), self.sf(58.0), self.sf(28.0)),
        );
    }

    fn draw_battery(&self, g: &Graphics, theme: &FluentTheme, body: RectF) {
        let stroke = (1.5 * self.scale).max(1.0);
        let outline = if self.valid() || self.coarse() { theme.text_secondary } else { theme.text_disabled };
        stroke_rounded(g, outline, stroke, body, self.sf(6.0));
        fill_rounded(
            g,
            outline,
            gdip::rect(body.X + body.Width + self.sf(2.0), body.Y + body.Height / 2.0 - self.sf(5.0), self.sf(3.0), self.sf(10.0)),
            self.sf(1.5),
        );
        if self.valid() {
            let percentage = self.reading.as_ref().unwrap().percentage.unwrap();
            if percentage > 0 {
                let inset = self.sf(4.0);
                let inner = gdip::rect(body.X + inset, body.Y + inset, body.Width - inset * 2.0, body.Height - inset * 2.0);
                let width = self.sf(3.0).max(inner.Width * percentage as f32 / 100.0);
                let fill = if self.charging() {
                    theme.charging
                } else if self.low() {
                    theme.low
                } else {
                    theme.battery
                };
                fill_rounded(g, fill, gdip::rect(inner.X, inner.Y, width, inner.Height), self.sf(3.0));
            }
        }
        if self.charging() {
            // Bolt with a ring in the surface color so it reads over both the fill and the empty part.
            let cx = body.X + body.Width / 2.0;
            let cy = body.Y + body.Height / 2.0;
            let u = self.sf(1.0);
            let bolt = [
                point(cx + 1.5 * u, cy - 9.0 * u),
                point(cx - 5.0 * u, cy + 1.5 * u),
                point(cx - 0.5 * u, cy + 1.5 * u),
                point(cx - 1.5 * u, cy + 9.0 * u),
                point(cx + 5.0 * u, cy - 1.5 * u),
                point(cx + 0.5 * u, cy - 1.5 * u),
            ];
            let path = Path::new();
            path.add_polygon(&bolt);
            g.draw_path(&Pen::new(theme.background, 3.0 * self.scale).round_join(), &path);
            g.fill_path(&Brush::solid(theme.text_primary), &path);
        }
    }

    pub fn visible_samples(&self) -> Vec<BatterySample> {
        let Some(reading) = &self.reading else { return Vec::new() };
        let now = (self.clock)();
        let history = self.history.as_ref().map(|h| h.borrow());
        let key = history.as_ref().and_then(|h| h.resolve_key(Some(reading)));
        let mut samples = match (&history, &key) {
            (Some(h), Some(k)) => h.query(Some(k), now - self.range(), now),
            _ => Vec::new(),
        };
        // Extend the line to "now" with the live reading, unless the log already ended long ago.
        if self.valid()
            && key.as_deref().is_some_and(|k| history::key_for(Some(reading)).is_some_and(|own| own.to_lowercase() == k.to_lowercase()))
        {
            let last = samples.last();
            if last.is_none_or(|l| now - l.utc <= history::gap_limit() && l.utc < now) {
                samples.push(BatterySample { utc: now, percent: reading.percentage.unwrap(), charging: reading.is_charging });
            }
        }
        samples
    }

    fn plot(&self) -> RECT {
        self.r(PLOT)
    }

    fn y(plot: &RECT, percent: i32) -> i32 {
        plot.bottom - ((plot.bottom - plot.top) as f64 * percent as f64 / 100.0).round() as i32
    }

    fn x(&self, plot: &RECT, from: DateTime<Utc>, utc: DateTime<Utc>) -> f32 {
        let span = self.range().num_milliseconds() as f64;
        plot.left as f32 + ((utc - from).num_milliseconds() as f64 / span * (plot.right - plot.left) as f64) as f32
    }

    fn draw_chart(&self, g: &Graphics, theme: &FluentTheme) {
        let card = self.r(CARD);
        let cardf = gdip::rect(card.left as f32, card.top as f32, (card.right - card.left) as f32, (card.bottom - card.top) as f32);
        fill_rounded(g, theme.card, cardf, self.sf(8.0));
        stroke_rounded(
            g,
            theme.card_stroke,
            1.0,
            gdip::rect(cardf.X + 0.5, cardf.Y + 0.5, cardf.Width - 1.0, cardf.Height - 1.0),
            self.sf(8.0),
        );
        let segments = self.r(SEGMENT);
        fill_rounded(
            g,
            theme.control_fill,
            gdip::rect(
                segments.left as f32,
                segments.top as f32,
                (segments.right - segments.left) as f32,
                (segments.bottom - segments.top) as f32,
            ),
            self.sf(5.0),
        );
        self.text(g, "バッテリー推移", &self.title_font, theme.text_primary, self.r((28, 148, 120, 28)), align::VCENTER);

        let plot = self.plot();
        let now = (self.clock)();
        let from = now - self.range();
        let samples = self.visible_samples();

        for level in [0, 50, 100] {
            let y = Self::y(&plot, level);
            g.antialias(false);
            g.draw_line(
                if level == 0 { theme.axis_line } else { theme.grid_line },
                1.0,
                plot.left as f32,
                y as f32,
                plot.right as f32,
                y as f32,
            );
            g.antialias(true);
            let left = card.left + self.s(8.0);
            self.text(
                g,
                &format!("{level}%"),
                &self.small_font,
                theme.text_tertiary,
                irect(left, y - self.s(8.0), plot.left - self.s(8.0) - left, self.s(16.0)),
                align::RIGHT | align::VCENTER,
            );
        }
        self.draw_time_axis(g, theme, &plot, from, now);

        let mut any_charging = false;
        if let Some(last) = samples.last() {
            let state = g.save();
            let inflate = self.sf(12.0);
            g.set_clip(
                plot.left as f32 - inflate,
                plot.top as f32 - inflate,
                (plot.right - plot.left) as f32 + inflate * 2.0,
                (plot.bottom - plot.top) as f32 + inflate * 2.0,
            );
            any_charging = self.draw_charging_bands(g, theme, &plot, &samples, from);
            self.draw_series(g, theme, &plot, &samples, from);
            // The glowing "now" dot marks a live reading; a disconnected mouse has none.
            if self.valid() && now - last.utc <= history::gap_limit() {
                self.draw_dot(g, theme, point(self.x(&plot, from, last.utc), Self::y(&plot, last.percent) as f32), true);
            }
            g.restore(state);
        }
        if any_charging {
            self.draw_charging_key(g, theme);
        }
        // A line needs at least a few minutes of data; the first scan alone is only a dot.
        let sparse = samples.len() < 2 || samples[samples.len() - 1].utc - samples[0].utc < Duration::minutes(5);
        if sparse {
            let (mut title, mut detail) = ("まだ記録がありません", Some("使い続けると、ここに残量の推移が表示されます"));
            if self.reading.is_none() {
                title = "確認中…";
                detail = None;
            } else if self.coarse() {
                title = "推移を表示できません";
                detail = Some("このマウスは残量を段階でのみ返します");
            }
            // Mask the gridlines behind the message so the text stays readable.
            fill_rounded(
                g,
                theme.card,
                gdip::rect(
                    (plot.left - self.s(2.0)) as f32,
                    (plot.top + self.s(12.0)) as f32,
                    (plot.right - plot.left + self.s(4.0)) as f32,
                    self.sf(44.0),
                ),
                self.sf(4.0),
            );
            let message = irect(plot.left, plot.top + self.s(14.0), plot.right - plot.left, self.s(20.0));
            self.text(g, title, &self.text_font, theme.text_secondary, message, align::CENTER | align::VCENTER);
            if let Some(detail) = detail {
                let next = RECT { top: message.top + self.s(20.0), bottom: message.bottom + self.s(20.0), ..message };
                self.text(g, detail, &self.small_font, theme.text_tertiary, next, align::CENTER | align::VCENTER);
            }
        } else if self.hover_x.is_some() {
            self.draw_hover(g, theme, &plot, &samples, from);
        }
    }

    fn charging_band_alpha(theme: &FluentTheme) -> i32 {
        if theme.is_light {
            22
        } else {
            26
        }
    }

    fn draw_charging_bands(&self, g: &Graphics, theme: &FluentTheme, plot: &RECT, samples: &[BatterySample], from: DateTime<Utc>) -> bool {
        let mut any = false;
        let mut start: Option<DateTime<Utc>> = None;
        let band = theme.text_primary.with_alpha(Self::charging_band_alpha(theme));
        for i in 0..samples.len() {
            if samples[i].charging != Some(true) {
                continue;
            }
            any = true;
            let connected = i + 1 < samples.len() && samples[i + 1].utc - samples[i].utc <= history::gap_limit();
            if start.is_none() {
                start = Some(samples[i].utc);
            }
            if connected && samples[i + 1].charging == Some(true) {
                continue;
            }
            // One rectangle per charging period, so overlapping edges do not darken the band.
            let end = if connected { samples[i + 1].utc } else { samples[i].utc };
            let left = self.x(plot, from, start.unwrap());
            let right = (left + self.sf(2.0)).max(self.x(plot, from, end));
            g.fill_rect(band, left, plot.top as f32, right - left, (plot.bottom - plot.top) as f32);
            start = None;
        }
        any
    }

    fn draw_series(&self, g: &Graphics, theme: &FluentTheme, plot: &RECT, samples: &[BatterySample], from: DateTime<Utc>) {
        let mut runs: Vec<Vec<PointF>> = Vec::new();
        for i in 0..samples.len() {
            if runs.is_empty() || samples[i].utc - samples[i - 1].utc > history::gap_limit() {
                runs.push(Vec::new());
            }
            let run = runs.last_mut().unwrap();
            let p = point(self.x(plot, from, samples[i].utc), Self::y(plot, samples[i].percent) as f32);
            // A week holds thousands of samples; keep about two points per pixel column.
            if run.len() >= 2 && i < samples.len() - 1 && p.X - run[run.len() - 2].X < 1.0 {
                let last = run.len() - 1;
                run[last] = p;
            } else {
                run.push(p);
            }
        }
        let line = theme.battery;
        for points in &runs {
            if points.len() == 1 {
                g.fill_ellipse(line, points[0].X - self.sf(2.5), points[0].Y - self.sf(2.5), self.sf(5.0), self.sf(5.0));
                continue;
            }
            let first = points[0];
            let last = points[points.len() - 1];
            let area = Path::new();
            area.add_lines(points);
            area.add_line(last, point(last.X, plot.bottom as f32));
            area.add_line(point(last.X, plot.bottom as f32), point(first.X, plot.bottom as f32));
            area.close();
            let fill = Brush::linear(
                point(0.0, plot.top as f32 - 1.0),
                point(0.0, plot.bottom as f32 + 1.0),
                line.with_alpha(if theme.is_light { 60 } else { 92 }),
                line.with_alpha(if theme.is_light { 6 } else { 10 }),
            );
            g.fill_path(&fill, &area);
            if !theme.is_light {
                g.draw_lines(&Pen::new(line.with_alpha(46), 6.0 * self.scale).round(), points);
            }
            g.draw_lines(&Pen::new(line, 2.0 * self.scale).round(), points);
        }
    }

    fn draw_dot(&self, g: &Graphics, theme: &FluentTheme, center: PointF, glow: bool) {
        let r = 4.5 * self.scale;
        if glow && !theme.is_light {
            g.fill_ellipse(theme.battery.with_alpha(60), center.X - r * 1.9, center.Y - r * 1.9, r * 3.8, r * 3.8);
        }
        g.fill_ellipse(theme.battery, center.X - r, center.Y - r, r * 2.0, r * 2.0);
        let inner = r * 0.5;
        g.fill_ellipse(Color::WHITE, center.X - inner, center.Y - inner, inner * 2.0, inner * 2.0);
    }

    fn draw_charging_key(&self, g: &Graphics, theme: &FluentTheme) {
        let (title_width, _) = self.measure(g, "バッテリー推移", &self.title_font);
        let x = self.s(28.0) + title_width + self.s(10.0);
        let swatch = gdip::rect(x as f32, (self.s(162.0) - self.s(5.0)) as f32, self.sf(10.0), self.sf(10.0));
        fill_rounded(g, blend(theme.text_primary, theme.card, Self::charging_band_alpha(theme) as f32 / 255.0), swatch, self.sf(2.0));
        stroke_rounded(
            g,
            theme.axis_line,
            1.0,
            gdip::rect(swatch.X + 0.5, swatch.Y + 0.5, swatch.Width - 1.0, swatch.Height - 1.0),
            self.sf(2.0),
        );
        self.text(
            g,
            "充電中",
            &self.small_font,
            theme.text_tertiary,
            irect((swatch.X + swatch.Width) as i32 + self.s(4.0), self.s(152.0), self.s(60.0), self.s(20.0)),
            align::VCENTER,
        );
    }

    fn draw_time_axis(&self, g: &Graphics, theme: &FluentTheme, plot: &RECT, from_utc: DateTime<Utc>, now_utc: DateTime<Utc>) {
        let from_local = from_utc.with_timezone(&Local);
        let now_local = now_utc.with_timezone(&Local);
        let mut ticks: Vec<(DateTime<Local>, bool)> = Vec::new();
        if self.week {
            let mut t = local_at(from_local.date_naive().and_time(NaiveTime::MIN)) + Duration::hours(12);
            while t < now_local {
                if t > from_local {
                    ticks.push((t, t.hour() == 0));
                }
                t += Duration::hours(12);
            }
        } else {
            // Labels every 6 hours from the first full hour, with a minor tick in between.
            let first = local_at(from_local.date_naive().and_hms_opt(from_local.hour(), 0, 0).unwrap()) + Duration::hours(1);
            let mut i = 0;
            loop {
                let t = first + Duration::hours(3 * i);
                if t >= now_local {
                    break;
                }
                ticks.push((t, i % 2 == 0));
                i += 1;
            }
        }
        let axis_y = Self::y(plot, 0);
        let label_top = axis_y + self.s(8.0);
        let (now_width, _) = self.measure(g, "現在", &self.small_font);
        let limit = plot.right - now_width - self.s(10.0);
        self.text(
            g,
            "現在",
            &self.small_font,
            theme.text_tertiary,
            irect(plot.right - now_width, label_top, now_width + self.s(2.0), self.s(16.0)),
            align::LEFT,
        );
        g.antialias(false);
        g.draw_line(theme.axis_line, 1.0, plot.right as f32, axis_y as f32, plot.right as f32, (axis_y + self.s(4.0)) as f32);
        let mut last_right = i32::MIN;
        let mut last_label_date = None;
        for (t, major) in ticks {
            let x = self.x(plot, from_utc, t.with_timezone(&Utc)).round() as i32;
            g.draw_line(theme.axis_line, 1.0, x as f32, axis_y as f32, x as f32, (axis_y + self.s(if major { 4.0 } else { 2.0 })) as f32);
            if !major {
                continue;
            }
            let label = self.tick_label(t, now_local, last_label_date);
            let (w, _) = self.measure(g, &label, &self.small_font);
            let left = self.s((CARD.0 + 8) as f32).max(x - w / 2);
            if last_right != i32::MIN && left < last_right + self.s(8.0) || left + w > limit {
                continue;
            }
            g.antialias(true);
            self.text(g, &label, &self.small_font, theme.text_tertiary, irect(left, label_top, w + self.s(2.0), self.s(16.0)), align::LEFT);
            g.antialias(false);
            last_right = left + w;
            last_label_date = Some(t.date_naive());
        }
        g.antialias(true);
    }

    fn tick_label(&self, local: DateTime<Local>, now_local: DateTime<Local>, previous: Option<chrono::NaiveDate>) -> String {
        let date = local.date_naive();
        let today = now_local.date_naive();
        let md = format!("{}/{}", date.format("%-m"), date.format("%-d"));
        let day = if date == today {
            "本日".to_string()
        } else if Some(date) == today.pred_opt() {
            "昨日".to_string()
        } else {
            md.clone()
        };
        if self.week {
            return if day == "本日" || day == "昨日" { day } else { md };
        }
        let time = local.format("%-H:%M").to_string();
        if previous == Some(date) {
            time
        } else {
            format!("{day} {time}")
        }
    }

    fn draw_hover(&self, g: &Graphics, theme: &FluentTheme, plot: &RECT, samples: &[BatterySample], from: DateTime<Utc>) {
        let hover = self.hover_x.unwrap() as f32;
        let mut nearest: Option<(&BatterySample, f32)> = None;
        let mut best = f32::MAX;
        for sample in samples {
            let x = self.x(plot, from, sample.utc);
            if x < plot.left as f32 - 1.0 || x > plot.right as f32 + 1.0 {
                continue;
            }
            let distance = (x - hover).abs();
            if distance < best {
                best = distance;
                nearest = Some((sample, x));
            }
        }
        let Some((nearest, nearest_x)) = nearest else { return };
        let p = point(nearest_x, Self::y(plot, nearest.percent) as f32);
        g.antialias(false);
        let gx = nearest_x.round();
        g.draw_line(theme.axis_line, 1.0, gx, plot.top as f32, gx, plot.bottom as f32);
        g.antialias(true);
        self.draw_dot(g, theme, p, false);

        let local = nearest.utc.with_timezone(&Local);
        let when = if self.week { local.format("%-m/%-d %-H:%M").to_string() } else { local.format("%-H:%M").to_string() };
        let text = format!("{when}   {}%{}", nearest.percent, if nearest.charging == Some(true) { "  充電中" } else { "" });
        let (tw, th) = self.measure(g, &text, &self.small_font);
        let card = self.r(CARD);
        let width = tw + self.s(16.0);
        let height = th + self.s(8.0);
        let left = (card.left + self.s(6.0)).max((card.right - self.s(6.0) - width).min(nearest_x as i32 - width / 2));
        let mut top = p.Y as i32 - self.s(12.0) - height;
        // Above a high point the tooltip would slide under the 24時間/7日間 buttons; show it below instead.
        if top < self.r(SEGMENT).bottom + self.s(4.0) {
            top = p.Y as i32 + self.s(12.0);
        }
        let boxf = gdip::rect(left as f32, top as f32, width as f32, height as f32);
        fill_rounded(g, theme.tooltip, boxf, self.sf(4.0));
        stroke_rounded(
            g,
            theme.tooltip_stroke,
            1.0,
            gdip::rect(boxf.X + 0.5, boxf.Y + 0.5, boxf.Width - 1.0, boxf.Height - 1.0),
            self.sf(4.0),
        );
        self.text(g, &text, &self.small_font, theme.text_primary, irect(left, top, width, height), align::CENTER | align::VCENTER);
    }

    fn button_text(&self, id: usize) -> &'static str {
        match id {
            ID_DAY => "24時間",
            ID_WEEK => "7日間",
            ID_REFRESH => {
                if self.refreshing {
                    "更新中…"
                } else {
                    "今すぐ更新"
                }
            }
            ID_SETTINGS => "設定",
            _ => "閉じる",
        }
    }

    fn selected(&self, id: usize) -> bool {
        (id == ID_DAY && !self.week) || (id == ID_WEEK && self.week)
    }

    fn surface(theme: &FluentTheme, kind: ButtonKind) -> Color {
        if kind == ButtonKind::Segment {
            theme.control_fill
        } else {
            theme.footer
        }
    }

    /// A Windows 11 style button (FlyoutButton in the C# version).
    fn draw_button(&self, g: &Graphics, theme: &FluentTheme, spec: &ButtonSpec, bounds: RECT, state: ButtonState) {
        let surface = Self::surface(theme, spec.kind);
        let (x, y) = (bounds.left as f32, bounds.top as f32);
        let (w, h) = ((bounds.right - bounds.left) as f32, (bounds.bottom - bounds.top) as f32);
        g.fill_rect(surface, x, y, w, h);
        let mut radius = 4.0 * self.scale;
        let selected = self.selected(spec.id);
        let (fill, ink) = match spec.kind {
            ButtonKind::Accent => (
                Some(if !state.enabled {
                    theme.accent_disabled
                } else if state.pressed {
                    theme.accent_pressed
                } else if state.hover {
                    theme.accent_hover
                } else {
                    theme.accent
                }),
                if state.enabled { theme.text_on_accent } else { theme.text_on_accent_disabled },
            ),
            ButtonKind::Segment => {
                radius = 3.0 * self.scale;
                (
                    if selected {
                        Some(theme.segment_selected)
                    } else if state.pressed {
                        Some(theme.pressed_on(surface))
                    } else if state.hover {
                        Some(theme.hover_on(surface))
                    } else {
                        None
                    },
                    if selected { theme.text_primary } else { theme.text_secondary },
                )
            }
            ButtonKind::Subtle => (
                if state.pressed {
                    Some(theme.pressed_on(surface))
                } else if state.hover {
                    Some(theme.hover_on(surface))
                } else {
                    None
                },
                if state.enabled { theme.text_primary } else { theme.text_disabled },
            ),
        };
        if let Some(fill) = fill {
            fill_rounded(g, fill, gdip::rect(x, y, w, h), radius);
        }
        if spec.kind == ButtonKind::Segment && selected {
            let stroke = if theme.is_light { theme.control_stroke } else { blend(Color::WHITE, theme.segment_selected, 0.06) };
            stroke_rounded(g, stroke, 1.0, gdip::rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0), radius);
        }
        let font = if spec.kind == ButtonKind::Segment { &self.small_font } else { &self.button_font };
        let text = self.button_text(spec.id);
        let glyph = spec.glyph.zip(self.button_glyph_font.as_ref());
        let draw_text_label = spec.show_text || glyph.is_none();
        let (text_width, _) = if draw_text_label { self.measure(g, text, font) } else { (0, 0) };
        let glyph_size = if glyph.is_some() { self.s(16.0) } else { 0 };
        let gap = if glyph.is_some() && draw_text_label { self.s(8.0) } else { 0 };
        let content = glyph_size + gap + text_width;
        let left = bounds.left + ((bounds.right - bounds.left) - content) / 2;
        if let Some((glyph, glyph_font)) = glyph {
            let top = bounds.top + ((bounds.bottom - bounds.top) - glyph_size) / 2;
            g.draw_glyph(glyph, glyph_font, ink, gdip::rect(left as f32, top as f32, glyph_size as f32, glyph_size as f32));
        }
        if draw_text_label {
            let text_left = left + glyph_size + gap;
            self.text(
                g,
                text,
                font,
                ink,
                RECT { left: text_left, top: bounds.top, right: bounds.right, bottom: bounds.bottom },
                align::VCENTER,
            );
        }
        if state.focused {
            let s = self.scale;
            stroke_rounded(g, theme.text_primary, 2.0 * s, gdip::rect(x + s, y + s, w - 2.0 * s, h - 2.0 * s), radius);
        }
    }
}

fn local_at(naive: chrono::NaiveDateTime) -> DateTime<Local> {
    Local.from_local_datetime(&naive).earliest().unwrap_or_else(|| Local.from_utc_datetime(&naive))
}

#[derive(Clone, Copy, Default)]
struct ButtonState {
    hover: bool,
    pressed: bool,
    focused: bool,
    enabled: bool,
}

/// Renders the flyout to a PNG (the --capture option).
pub fn save_preview(reading: &BatteryReading, poll_seconds: i32, theme_preference: &str, path: &std::path::Path) -> Result<(), String> {
    let _gdiplus = gdip::Startup::new().ok_or("GDI+ を開始できません。")?;
    theme::set_preference(theme_preference);
    let mut view = View::new(super::dpi_scale());
    view.reading = Some(reading.clone());
    view.poll_seconds = poll_seconds;
    view.history = Some(Rc::new(RefCell::new(BatteryHistory::load(Some(history::default_path()), Utc::now(), None))));
    let (width, height) = (view.width(), view.height());
    let buffer = Buffer::new(width, height).ok_or("ビットマップを作成できません。")?;
    view.paint(buffer.dc, true);
    let bitmap = gdip::Bitmap::from_hbitmap(buffer.bitmap);
    bitmap.save_png(path)
}

/// An off-screen 32-bit DIB for flicker-free painting.
struct Buffer {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}

impl Buffer {
    fn new(width: i32, height: i32) -> Option<Buffer> {
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            ReleaseDC(std::ptr::null_mut(), screen);
            if dc.is_null() || bitmap.is_null() {
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                return None;
            }
            let old = SelectObject(dc, bitmap as HGDIOBJ);
            Some(Buffer { dc, bitmap, old })
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap as HGDIOBJ);
            DeleteDC(self.dc);
        }
    }
}

/// The popup window. State lives behind GWLP_USERDATA; the tray keeps this handle.
pub struct Popup {
    pub hwnd: HWND,
    state: *const PopupState,
}

struct PopupState {
    view: RefCell<View>,
    owner: HWND,
    buttons: RefCell<Vec<(usize, HWND)>>,
    hover_button: Cell<usize>,
    auto_hidden_tick: Cell<u32>,
    tracking_mouse: Cell<bool>,
}

const CLASS_NAME: &str = "MouseBatteryIndicator.Popup";

impl Popup {
    pub fn create(owner: HWND, history: Rc<RefCell<BatteryHistory>>) -> Popup {
        let scale = super::dpi_scale();
        let mut view = View::new(scale);
        view.history = Some(history);
        let (width, height) = (view.width(), view.height());
        let state = Box::into_raw(Box::new(PopupState {
            view: RefCell::new(view),
            owner,
            buttons: RefCell::new(Vec::new()),
            hover_button: Cell::new(0),
            auto_hidden_tick: Cell::new(0),
            tracking_mouse: Cell::new(false),
        }));
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = wide(CLASS_NAME);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(popup_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            RegisterClassExW(&wc);
            let title = wide(crate::APP_NAME);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_CONTROLPARENT,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                width,
                height,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                state as *const _,
            );
            let popup = Popup { hwnd, state };
            popup.create_buttons();
            let rounded = super::try_round(hwnd);
            (*state).view.borrow_mut().rounded_by_dwm = rounded;
            popup.apply_theme();
            popup
        }
    }

    fn state(&self) -> &PopupState {
        unsafe { &*self.state }
    }

    fn create_buttons(&self) {
        let state = self.state();
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class = wide("BUTTON");
        let tooltip = unsafe {
            let class = wide("tooltips_class32");
            CreateWindowExW(
                WS_EX_TOPMOST,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                self.hwnd,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        let view = state.view.borrow();
        for spec in &BUTTONS {
            let bounds = view.r(spec.bounds);
            let label = wide(match spec.id {
                ID_DAY => "24時間の推移を表示",
                ID_WEEK => "7日間の推移を表示",
                ID_SETTINGS => "設定メニュー",
                ID_CLOSE => "閉じる（通知領域に常駐）",
                _ => "今すぐ更新",
            });
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    label.as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    bounds.bottom - bounds.top,
                    self.hwnd,
                    spec.id as HMENU,
                    instance,
                    std::ptr::null(),
                )
            };
            unsafe { SetWindowSubclass(hwnd, Some(button_subclass), spec.id, 0) };
            if (spec.id == ID_SETTINGS || spec.id == ID_CLOSE) && !tooltip.is_null() {
                let mut text = wide(if spec.id == ID_SETTINGS { "設定" } else { "閉じる" });
                let mut info: TTTOOLINFOW = unsafe { std::mem::zeroed() };
                info.cbSize = std::mem::size_of::<TTTOOLINFOW>() as u32;
                info.uFlags = TTF_IDISHWND | TTF_SUBCLASS;
                info.hwnd = self.hwnd;
                info.uId = hwnd as usize;
                info.lpszText = text.as_mut_ptr();
                unsafe { SendMessageW(tooltip, TTM_ADDTOOLW, 0, &info as *const _ as LPARAM) };
            }
            state.buttons.borrow_mut().push((spec.id, hwnd));
        }
    }

    pub fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd) != 0 }
    }

    /// True right after a click outside (such as on the tray icon) closed the popup.
    pub fn just_auto_hidden(&self) -> bool {
        let tick = self.state().auto_hidden_tick.get();
        tick != 0 && unsafe { GetTickCount() }.wrapping_sub(tick) < 500
    }

    pub fn hide(&self) {
        unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }

    /// Follows the current Windows mode and accent; called on show and when Windows settings change.
    pub fn apply_theme(&self) {
        let rounded = self.state().view.borrow().rounded_by_dwm;
        if rounded {
            super::try_set_border(self.hwnd, theme::current().window_stroke);
        }
        unsafe { InvalidateRect(self.hwnd, std::ptr::null(), 1) };
        for (_, button) in self.state().buttons.borrow().iter() {
            unsafe { InvalidateRect(*button, std::ptr::null(), 1) };
        }
    }

    pub fn update_reading(&self, reading: Option<&BatteryReading>, busy: bool, interval: i32) {
        {
            let mut view = self.state().view.borrow_mut();
            view.reading = reading.cloned();
            view.refreshing = busy;
            view.poll_seconds = interval;
        }
        if let Some((_, button)) = self.state().buttons.borrow().iter().find(|(id, _)| *id == ID_REFRESH) {
            unsafe { EnableWindow(*button, (!busy) as i32) };
        }
        self.apply_theme();
    }

    pub fn show_near_tray(&self) {
        self.apply_theme();
        let (width, height, margin) = {
            let mut view = self.state().view.borrow_mut();
            view.hover_x = None;
            (view.width(), view.height(), view.s(12.0))
        };
        let (cx, cy) = super::cursor_position();
        let monitor = unsafe { MonitorFromPoint(POINT { x: cx, y: cy }, MONITOR_DEFAULTTONEAREST) };
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        unsafe { GetMonitorInfoW(monitor, &mut info) };
        let area = info.rcWork;
        // Open next to the taskbar wherever it is docked (other app bars do not count).
        let edge = taskbar_edge(&info.rcMonitor);
        let x = if edge == 0 { area.left + margin } else { area.right - width - margin };
        let y = if edge == 1 { area.top + margin } else { area.bottom - height - margin };
        unsafe {
            SetWindowPos(self.hwnd, HWND_TOPMOST, x.max(area.left), y.max(area.top), width, height, SWP_SHOWWINDOW);
            SetForegroundWindow(self.hwnd);
            // Keyboard focus cues appear only after keyboard use, as in WinForms.
            SendMessageW(self.hwnd, WM_CHANGEUISTATE, ((UISF_HIDEFOCUS | UISF_HIDEACCEL) << 16 | UIS_SET) as WPARAM, 0);
            if let Some((_, first)) = self.state().buttons.borrow().first() {
                SetFocus(*first);
            }
        }
    }

    /// Lets Tab, Enter, Space and Esc work in the popup.
    pub fn translate(&self, msg: &MSG) -> bool {
        self.visible() && unsafe { IsDialogMessageW(self.hwnd, msg) } != 0
    }
}

fn set_range(state: &PopupState, hwnd: HWND, week: bool) {
    {
        let mut view = state.view.borrow_mut();
        view.week = week;
        view.hover_x = None;
    }
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    for (_, button) in state.buttons.borrow().iter() {
        unsafe { InvalidateRect(*button, std::ptr::null(), 0) };
    }
}

/// 0 = left, 1 = top, 2 = right, 3 = bottom.
fn taskbar_edge(monitor: &RECT) -> u32 {
    let mut data: APPBARDATA = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<APPBARDATA>() as u32;
    if unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut data) } != 0 {
        let bar = data.rc;
        let intersects = bar.left < monitor.right && bar.right > monitor.left && bar.top < monitor.bottom && bar.bottom > monitor.top;
        if data.uEdge <= 3 && intersects {
            return data.uEdge;
        }
    }
    3
}

unsafe fn state_of(hwnd: HWND) -> Option<&'static PopupState> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PopupState;
    ptr.as_ref()
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let Some(state) = state_of(hwnd) else { return DefWindowProcW(hwnd, msg, wparam, lparam) };
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let view = state.view.borrow();
            if let Some(buffer) = Buffer::new(view.width(), view.height()) {
                view.paint(buffer.dc, false);
                BitBlt(hdc, 0, 0, view.width(), view.height(), buffer.dc, 0, 0, SRCCOPY);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_DRAWITEM => {
            let item = &*(lparam as *const DRAWITEMSTRUCT);
            let id = item.CtlID as usize;
            if let Some(spec) = BUTTONS.iter().find(|s| s.id == id) {
                let view = state.view.borrow();
                let width = item.rcItem.right - item.rcItem.left;
                let height = item.rcItem.bottom - item.rcItem.top;
                if let Some(buffer) = Buffer::new(width.max(1), height.max(1)) {
                    let g = Graphics::from_hdc(buffer.dc);
                    g.antialias(true);
                    let theme = theme::current();
                    let button_state = ButtonState {
                        hover: state.hover_button.get() == id,
                        pressed: item.itemState & ODS_SELECTED != 0,
                        focused: item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0,
                        enabled: item.itemState & ODS_DISABLED == 0,
                    };
                    view.draw_button(&g, &theme, spec, irect(0, 0, width, height), button_state);
                    drop(g);
                    BitBlt(item.hDC, item.rcItem.left, item.rcItem.top, width, height, buffer.dc, 0, 0, SRCCOPY);
                }
            }
            1
        }
        WM_COMMAND => {
            let id = wparam & 0xFFFF;
            match id {
                ID_DAY => set_range(state, hwnd, false),
                ID_WEEK => set_range(state, hwnd, true),
                ID_REFRESH => {
                    PostMessageW(state.owner, WM_COMMAND, CMD_REFRESH, 0);
                }
                ID_SETTINGS => {
                    PostMessageW(state.owner, WM_COMMAND, CMD_SETTINGS, 0);
                }
                ID_CLOSE => {
                    ShowWindow(hwnd, SW_HIDE);
                }
                // Esc from IsDialogMessage.
                x if x == IDCANCEL as usize => {
                    ShowWindow(hwnd, SW_HIDE);
                }
                // Enter from IsDialogMessage presses the focused button, as in WinForms.
                x if x == IDOK as usize => {
                    let focus = GetFocus();
                    if state.buttons.borrow().iter().any(|(_, button)| *button == focus) {
                        PostMessageW(focus, BM_CLICK, 0, 0);
                    }
                }
                _ => {}
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                // Clicking the tray icon deactivates the popup before the click arrives; remember it for toggling.
                if IsWindowVisible(hwnd) != 0 {
                    state.auto_hidden_tick.set(GetTickCount().max(1));
                }
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_MOUSEMOVE => {
            if !state.tracking_mouse.get() {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
                state.tracking_mouse.set(true);
            }
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let (next, card) = {
                let view = state.view.borrow();
                let plot = view.plot();
                let (ix, iy) = (view.s(6.0), view.s(10.0));
                let inside = x >= plot.left - ix && x < plot.right + ix && y >= plot.top - iy && y < plot.bottom + iy;
                (if inside { Some(x.clamp(plot.left, plot.right)) } else { None }, view.r(CARD))
            };
            let changed = state.view.borrow().hover_x != next;
            if changed {
                state.view.borrow_mut().hover_x = next;
                InvalidateRect(hwnd, &card, 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            state.tracking_mouse.set(false);
            let had = state.view.borrow().hover_x.is_some();
            if had {
                state.view.borrow_mut().hover_x = None;
                let card = state.view.borrow().r(CARD);
                InvalidateRect(hwnd, &card, 0);
            }
            0
        }
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Tracks hover for the owner-drawn buttons.
unsafe extern "system" fn button_subclass(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, id: usize, _data: usize) -> LRESULT {
    let parent = GetParent(hwnd);
    match msg {
        WM_MOUSEMOVE => {
            if let Some(state) = state_of(parent) {
                if state.hover_button.get() != id {
                    state.hover_button.set(id);
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut track);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
            }
        }
        WM_MOUSELEAVE => {
            if let Some(state) = state_of(parent) {
                if state.hover_button.get() == id {
                    state.hover_button.set(0);
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
        }
        // Owner-drawn buttons paint every pixel; skipping the erase avoids flicker.
        WM_ERASEBKGND => return 1,
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(button_subclass), id);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::path::PathBuf;

    fn sample(percent: Option<i32>, charging: bool) -> BatteryReading {
        BatteryReading {
            connected: percent.is_some(),
            percentage: percent,
            is_charging: percent.map(|_| charging),
            device_name: "Razer Viper V3 Pro".into(),
            connection: "USB wireless".into(),
            detail: "Synthetic UI test data".into(),
            timestamp: Local.with_ymd_and_hms(2026, 1, 1, 12, 34, 56).unwrap(),
            provider: "Razer".into(),
            ..Default::default()
        }
    }

    fn output_directory() -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("ui-previews");
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// Paints the view with its buttons and returns a sampled pixel signature and the color count.
    fn render(view: &View, save: Option<&str>) -> (u64, usize) {
        let buffer = Buffer::new(view.width(), view.height()).unwrap();
        view.paint(buffer.dc, true);
        if let Some(name) = save {
            gdip::Bitmap::from_hbitmap(buffer.bitmap).save_png(&output_directory().join(name)).unwrap();
        }
        let mut colors = std::collections::HashSet::new();
        let mut signature = 17u64;
        for y in (0..view.height()).step_by(3) {
            for x in (0..view.width()).step_by(3) {
                let pixel = unsafe { GetPixel(buffer.dc, x, y) };
                colors.insert(pixel);
                signature = signature.wrapping_mul(31).wrapping_add(pixel as u64);
            }
        }
        (signature, colors.len())
    }

    #[test]
    fn previews_render_each_state_differently() {
        let _guard = crate::ui::test_lock();
        let _gdiplus = gdip::Startup::new().unwrap();
        let mut view = View::new(1.0);
        let states = [sample(Some(100), false), sample(Some(0), false), sample(None, false), sample(Some(17), true)];
        let names = ["popup-100.png", "popup-0.png", "popup-offline.png", "popup-charging.png"];
        let mut signatures = Vec::new();
        for (state, name) in states.iter().zip(names) {
            view.reading = Some(state.clone());
            let (signature, colors) = render(&view, Some(name));
            assert!(colors > 20, "{name} contains rendered text and controls ({colors} colors)");
            signatures.push(signature);
        }
        signatures.sort();
        signatures.dedup();
        assert_eq!(signatures.len(), states.len(), "full, empty, unavailable and charging previews differ");
    }

    #[test]
    fn refresh_is_disabled_while_updating_and_close_hides() {
        let _guard = crate::ui::test_lock();
        let _gdiplus = gdip::Startup::new().unwrap();
        let history = Rc::new(RefCell::new(BatteryHistory::new(None)));
        let popup = Popup::create(std::ptr::null_mut(), history);
        assert!(!popup.hwnd.is_null());
        let refresh = popup.state().buttons.borrow().iter().find(|(id, _)| *id == ID_REFRESH).unwrap().1;
        let full = sample(Some(100), false);
        popup.update_reading(Some(&full), true, 15);
        assert_eq!(unsafe { IsWindowEnabled(refresh) }, 0, "refresh is disabled during an update");
        popup.update_reading(Some(&full), false, 60);
        assert_ne!(unsafe { IsWindowEnabled(refresh) }, 0, "refresh is available after an update");
        let style = unsafe { GetWindowLongW(popup.hwnd, GWL_EXSTYLE) } as u32;
        assert_ne!(style & WS_EX_TOOLWINDOW, 0, "details never add a taskbar button");
        let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        unsafe { GetClientRect(popup.hwnd, &mut client) };
        for (_, button) in popup.state().buttons.borrow().iter() {
            let mut bounds = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            unsafe {
                GetWindowRect(*button, &mut bounds);
                MapWindowPoints(std::ptr::null_mut(), popup.hwnd, &mut bounds as *mut RECT as *mut POINT, 2);
            }
            assert!(bounds.right > bounds.left && bounds.bottom > bounds.top, "every button has a usable size");
            assert!(bounds.left >= 0 && bounds.top >= 0 && bounds.right <= client.right && bounds.bottom <= client.bottom, "buttons fit");
        }
        // Alt+F4 / WM_CLOSE hides the reusable popup instead of destroying it.
        unsafe {
            SetWindowPos(popup.hwnd, std::ptr::null_mut(), -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            assert!(popup.visible());
            SendMessageW(popup.hwnd, WM_CLOSE, 0, 0);
            assert!(!popup.visible());
            assert_ne!(IsWindow(popup.hwnd), 0, "closing keeps the window");
            DestroyWindow(popup.hwnd);
        }
    }

    /// A week of synthetic use: discharge during the day, PC off at night, and a recharge when low.
    fn sample_history(now: DateTime<Utc>) -> (BatteryHistory, i32) {
        let mut history = BatteryHistory::new(None);
        let mut reading = sample(Some(55), false);
        let (mut level, mut charging) = (55.0f64, false);
        let mut t = now - Duration::minutes(60 * 24 * 7 + 60 * 12);
        while t <= now {
            let hour = t.with_timezone(&Local).hour();
            if !(2..8).contains(&hour) {
                if charging {
                    level += 5.0;
                    if level >= 100.0 {
                        level = 100.0;
                        charging = false;
                    }
                } else {
                    level -= 0.22;
                    if level <= 16.0 {
                        charging = true;
                    }
                }
                reading.percentage = Some(level.round() as i32);
                reading.is_charging = Some(charging);
                history.record(Some(&reading), t);
            }
            t += Duration::minutes(10);
        }
        (history, level.round() as i32)
    }

    #[test]
    fn design_previews() {
        let _guard = crate::ui::test_lock();
        let _gdiplus = gdip::Startup::new().unwrap();
        let now = Utc.with_ymd_and_hms(2026, 11, 8, 7, 20, 0).unwrap();
        let (history, current) = sample_history(now);
        let history = Rc::new(RefCell::new(history));
        for light in [false, true] {
            let accent = if light { gdip::Color::rgb(0, 95, 184) } else { gdip::Color::rgb(96, 205, 255) };
            theme::override_for_tests(light, accent);
            let name = if light { "light" } else { "dark" };
            let mut view = View::new(1.0);
            view.history = Some(history.clone());
            view.clock = Box::new(move || now);
            let mut live = sample(Some(current), false);
            live.timestamp = now.with_timezone(&Local);
            view.reading = Some(live);
            assert!(view.visible_samples().len() > 10, "the synthetic history is drawn");
            render(&view, Some(&format!("design-{name}-day.png")));
            let plot = view.plot();
            for (fraction, suffix) in [(0.62, "hover"), (0.03, "hover-high")] {
                view.hover_x = Some(plot.left + ((plot.right - plot.left) as f64 * fraction).round() as i32);
                render(&view, Some(&format!("design-{name}-{suffix}.png")));
            }
            view.hover_x = None;
            view.week = true;
            render(&view, Some(&format!("design-{name}-week.png")));
            view.week = false;
            let mut charging = sample(Some(17), true);
            charging.timestamp = now.with_timezone(&Local);
            view.reading = Some(charging);
            render(&view, Some(&format!("design-{name}-charging.png")));
            let mut low = sample(Some(12), false);
            low.device_name = "MX Master 3S".into();
            low.provider = "Logitech".into();
            low.connection = "USB レシーバー".into();
            view.reading = Some(low);
            render(&view, Some(&format!("design-{name}-low-empty.png")));
            view.reading = Some(crate::service::unavailable(Some("test"), "Razer Viper V3 Pro", "offline"));
            render(&view, Some(&format!("design-{name}-offline.png")));
        }
        theme::refresh();
    }
}
