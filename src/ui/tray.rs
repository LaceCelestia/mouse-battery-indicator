//! Notification-area icon, refresh loop and context menu (TrayApplication.cs).

use super::popup::{Popup, CMD_REFRESH, CMD_SETTINGS};
use super::{icon, theme, MessageKind};
use crate::history::{self, BatteryHistory};
use crate::model::{opt_eq_ignore_case, BatteryReading, BatteryScan};
use crate::native::{from_wide, wide, OwnedHandle};
use crate::service::{self, MouseBatteryService};
use crate::settings::{startup, AppSettings};
use crate::{applog, inventory, APP_NAME};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};
use windows_sys::Win32::UI::Controls::Dialogs::{GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS_NAME: &str = "MouseBatteryIndicator.Tray";
const TRAY_ID: u32 = 1;
const TIMER_ID: usize = 1;

// NIN_SELECT | NINF_KEY: Enter or Space on the focused icon.
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

const WM_TRAY: u32 = WM_APP + 1;
const WM_SCAN_DONE: u32 = WM_APP + 2;
const WM_SHOW_POPUP: u32 = WM_APP + 3;
const WM_DIAGNOSTICS_DONE: u32 = WM_APP + 4;

// Context menu command IDs.
const ID_SHOW: usize = 1;
const ID_REFRESH: usize = 2;
const ID_DEVICE_AUTO: usize = 100;
const ID_DEVICE_FIRST: usize = 101;
const ID_INTERVAL_FIRST: usize = 200;
const ID_COLOR_FIRST: usize = 300;
const ID_WEIGHT_FIRST: usize = 400;
const ID_THEME_FIRST: usize = 500;
const ID_NOTIFY: usize = 600;
const ID_STARTUP: usize = 601;
const ID_DIAGNOSTICS: usize = 700;
const ID_HELP: usize = 701;
const ID_EXIT: usize = 702;

const INTERVALS: [i32; 4] = [15, 30, 60, 120];
const COLOR_VALUES: [&str; 4] = ["auto", "green", "white", "black"];
const COLOR_LABELS: [&str; 4] = ["自動（Windows のテーマに合わせる）", "グリーン", "白", "黒"];
const WEIGHT_VALUES: [&str; 3] = ["light", "normal", "bold"];
const WEIGHT_LABELS: [&str; 3] = ["細め", "標準", "太め"];
const THEME_VALUES: [&str; 3] = ["auto", "light", "dark"];
const THEME_LABELS: [&str; 3] = ["自動（Windows に合わせる）", "ライト", "ダーク"];

const HELP_TEXT: &str = "タスクバー右側の数字が、マウスのバッテリー残量（%）です。\n\n数字が見つからない場合は、通知領域の「隠れているインジケーターを表示」（∧）を開き、数字をタスクバーへドラッグしてください。\n\n左クリック：機種名・残量・充電状態\n右クリック → 表示するマウス：表示対象を選択\n\n数字の下の緑の線は充電中の表示です。\n「--」は数値を取得できない状態です。残量を段階で返す機種は、詳細画面にその段階を表示します。";

struct Tray {
    hwnd: HWND,
    service: Arc<MouseBatteryService>,
    settings: RefCell<AppSettings>,
    history: Rc<RefCell<BatteryHistory>>,
    popup: Popup,
    reading: RefCell<Option<BatteryReading>>,
    devices: RefCell<Vec<BatteryReading>>,
    notification_device_id: RefCell<Option<String>>,
    current_icon: Cell<HICON>,
    icon_added: Cell<bool>,
    refreshing: Cell<bool>,
    saving_diagnostics: Cell<bool>,
    low_battery_notified: Cell<bool>,
    popup_open_at_press: Cell<bool>,
    taskbar_created: u32,
    scan_tx: Sender<BatteryScan>,
    scan_rx: Receiver<BatteryScan>,
    diagnostics_tx: Sender<Option<String>>,
    diagnostics_rx: Receiver<Option<String>>,
}

thread_local! {
    static TRAY: RefCell<Option<Rc<Tray>>> = const { RefCell::new(None) };
}

fn tray() -> Option<Rc<Tray>> {
    TRAY.with(|t| t.borrow().clone())
}

/// Runs the notification-area app until the user picks 終了. `show` opens the details popup at start.
pub fn run(show: bool) -> Result<i32, String> {
    let _gdiplus = super::gdip::Startup::new().ok_or("GDI+ could not be started.")?;
    let settings = AppSettings::load();
    theme::set_preference(&settings.theme);

    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = wide(CLASS_NAME);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(tray_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    unsafe { RegisterClassExW(&wc) };
    // A hidden top-level window (not message-only) so TaskbarCreated, setting and power broadcasts arrive.
    let title = wide(APP_NAME);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(crate::native::win32_error("CreateWindowEx", crate::native::last_error()));
    }

    let history = Rc::new(RefCell::new(BatteryHistory::load(Some(history::default_path()), chrono::Utc::now(), None)));
    let popup = Popup::create(hwnd, history.clone());
    let taskbar_created = {
        let name = wide("TaskbarCreated");
        unsafe { RegisterWindowMessageW(name.as_ptr()) }
    };
    let (scan_tx, scan_rx) = channel();
    let (diagnostics_tx, diagnostics_rx) = channel();
    let poll = settings.poll_seconds;
    let app = Rc::new(Tray {
        hwnd,
        service: Arc::new(MouseBatteryService::new()),
        settings: RefCell::new(settings),
        history,
        popup,
        reading: RefCell::new(None),
        devices: RefCell::new(Vec::new()),
        notification_device_id: RefCell::new(None),
        current_icon: Cell::new(std::ptr::null_mut()),
        icon_added: Cell::new(false),
        refreshing: Cell::new(false),
        saving_diagnostics: Cell::new(false),
        low_battery_notified: Cell::new(false),
        popup_open_at_press: Cell::new(false),
        taskbar_created,
        scan_tx,
        scan_rx,
        diagnostics_tx,
        diagnostics_rx,
    });
    TRAY.with(|t| *t.borrow_mut() = Some(app.clone()));

    app.update_icon();
    app.add_icon();
    unsafe { SetTimer(hwnd, TIMER_ID, (poll as u32) * 1000, None) };
    let show_listener = ShowListener::start(hwnd);
    app.refresh();
    if show {
        unsafe { PostMessageW(hwnd, WM_SHOW_POPUP, 0, 0) };
    }

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    let code = loop {
        let result = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if result == 0 {
            break msg.wParam as i32;
        }
        if result == -1 {
            break 1;
        }
        if app.popup.translate(&msg) {
            continue;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    };

    drop(show_listener);
    TRAY.with(|t| *t.borrow_mut() = None);
    let icon = app.current_icon.replace(std::ptr::null_mut());
    if !icon.is_null() {
        unsafe { DestroyIcon(icon) };
    }
    unsafe { DestroyWindow(app.popup.hwnd) };
    Ok(code)
}

impl Tray {
    fn notify_data(&self) -> NOTIFYICONDATAW {
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = TRAY_ID;
        data
    }

    fn fill_tip(&self, data: &mut NOTIFYICONDATAW) {
        let reading = self.reading.borrow();
        let reading = reading.as_ref();
        let charging = reading.is_some_and(|r| r.connected && r.is_charging == Some(true));
        let state = service::level_text(reading) + if charging { "（充電中）" } else { "" };
        let device = match reading {
            Some(r) if !r.device_name.trim().is_empty() => r.device_name.clone(),
            _ => "マウス".to_string(),
        };
        let tooltip: Vec<u16> = format!("{device}\n{state}").encode_utf16().collect();
        // The 63-character limit and ellipsis match the WinForms NotifyIcon.
        let tooltip = if tooltip.len() <= 63 {
            tooltip
        } else {
            let mut cut = tooltip[..62].to_vec();
            cut.push('…' as u16);
            cut
        };
        copy_into(&mut data.szTip, &tooltip);
        data.uFlags |= NIF_TIP | NIF_SHOWTIP;
    }

    fn add_icon(&self) {
        let mut data = self.notify_data();
        data.uFlags = NIF_MESSAGE | NIF_ICON;
        data.uCallbackMessage = WM_TRAY;
        data.hIcon = self.current_icon.get();
        self.fill_tip(&mut data);
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) } != 0;
        if added {
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) };
        }
        self.icon_added.set(added);
    }

    fn remove_icon(&self) {
        if self.icon_added.replace(false) {
            let data = self.notify_data();
            unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        }
    }

    fn update_icon(&self) {
        let (percent, charging) = {
            let reading = self.reading.borrow();
            match reading.as_ref() {
                Some(r) if r.connected => (r.percentage, r.is_charging == Some(true)),
                Some(r) => (None, r.is_charging == Some(true)),
                None => (None, false),
            }
        };
        let next = {
            let settings = self.settings.borrow();
            icon::create(percent, &settings.icon_color, charging, &settings.icon_weight)
        };
        let previous = self.current_icon.replace(next);
        if self.icon_added.get() {
            let mut data = self.notify_data();
            data.uFlags = NIF_ICON;
            data.hIcon = next;
            self.fill_tip(&mut data);
            if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) } == 0 {
                // Explorer may have restarted without a TaskbarCreated broadcast reaching us yet.
                self.icon_added.set(false);
                self.add_icon();
            }
        }
        if !previous.is_null() {
            unsafe { DestroyIcon(previous) };
        }
    }

    fn show_balloon(&self, title: &str, text: &str) {
        if !self.icon_added.get() {
            return;
        }
        let mut data = self.notify_data();
        data.uFlags = NIF_INFO;
        copy_into(&mut data.szInfoTitle, &title.encode_utf16().collect::<Vec<_>>());
        copy_into(&mut data.szInfo, &text.encode_utf16().collect::<Vec<_>>());
        data.dwInfoFlags = NIIF_WARNING;
        data.Anonymous.uTimeout = 6000;
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    fn poll_seconds(&self) -> i32 {
        self.settings.borrow().poll_seconds
    }

    fn restart_timer(&self) {
        unsafe { SetTimer(self.hwnd, TIMER_ID, (self.poll_seconds() as u32) * 1000, None) };
    }

    fn update_popup(&self) {
        let reading = self.reading.borrow().clone();
        self.popup.update_reading(reading.as_ref(), self.refreshing.get(), self.poll_seconds());
    }

    fn refresh(&self) {
        if self.refreshing.get() {
            return;
        }
        self.refreshing.set(true);
        self.update_popup();
        let service = self.service.clone();
        let sender = self.scan_tx.clone();
        let hwnd = self.hwnd as isize;
        std::thread::spawn(move || {
            let scan = match crate::worker::catch(|| service.scan()) {
                Ok(scan) => scan,
                Err(message) => {
                    applog::write(&message);
                    BatteryScan::diagnostic(message)
                }
            };
            if sender.send(scan).is_ok() {
                unsafe { PostMessageW(hwnd as HWND, WM_SCAN_DONE, 0, 0) };
            }
        });
    }

    fn on_scan_done(&self) {
        let Ok(scan) = self.scan_rx.try_recv() else { return };
        self.refreshing.set(false);
        *self.devices.borrow_mut() = scan.readings;
        {
            let devices = self.devices.borrow();
            self.history.borrow_mut().record_scan(&devices, chrono::Utc::now());
        }
        self.apply_selection();
        self.restart_timer();
        let (percent, charging, connected) = {
            let reading = self.reading.borrow();
            match reading.as_ref() {
                Some(r) => (r.percentage, r.is_charging == Some(true), r.connected),
                None => (None, false, false),
            }
        };
        if let (Some(percent), true) = (percent, connected) {
            if charging || percent > 25 {
                self.low_battery_notified.set(false);
            }
            let enabled = self.settings.borrow().low_battery_notification;
            if enabled && !charging && percent <= 20 && !self.low_battery_notified.get() {
                self.low_battery_notified.set(true);
                self.show_balloon("バッテリー残量低下", &format!("残量 {percent}%"));
            }
        }
    }

    fn apply_selection(&self) {
        let next = {
            let settings = self.settings.borrow();
            let devices = self.devices.borrow();
            let previous = self.reading.borrow();
            service::select(
                &devices,
                Some(settings.preferred_device_id.as_str()),
                previous.as_ref().and_then(|r| r.device_id.as_deref()),
                Some(settings.preferred_device_name.as_str()),
                Some(settings.preferred_device_container_id.as_str()),
            )
        };
        // A sleeping or briefly missing mouse becomes a placeholder without an ID; only a different
        // connected mouse resets the low-battery notice, so waking the same mouse does not notify again.
        if next.connected {
            if let Some(id) = next.device_id.as_deref() {
                let changed = !opt_eq_ignore_case(self.notification_device_id.borrow().as_deref(), Some(id));
                if changed {
                    *self.notification_device_id.borrow_mut() = Some(id.to_string());
                    self.low_battery_notified.set(false);
                }
            }
        }
        *self.reading.borrow_mut() = Some(next);
        self.update_icon();
        self.update_popup();
    }

    fn toggle_popup(&self) {
        let was_open = self.popup_open_at_press.replace(false) || self.popup.visible();
        if self.popup.visible() {
            self.popup.hide();
        } else if !was_open {
            self.show_popup();
        }
    }

    fn show_popup(&self) {
        self.update_popup();
        self.popup.show_near_tray();
    }

    fn save_settings(&self) {
        let result = self.settings.borrow_mut().save();
        if let Err(error) = result {
            applog::write(&format!("settings: {error}"));
            self.message(&format!("設定を保存できませんでした。\n{error}"), MessageKind::Warning);
        }
    }

    fn message(&self, text: &str, kind: MessageKind) {
        super::message_box_owned(self.hwnd, text, kind);
    }

    fn show_menu(&self) {
        let menu = Menu::build(self);
        let (x, y) = super::cursor_position();
        // Opened from the popup's settings button, the popup owns the menu so it stays open and active.
        let owner = if self.popup.visible() { self.popup.hwnd } else { self.hwnd };
        super::apply_menu_theme(!theme::current().is_light);
        let command = unsafe {
            SetForegroundWindow(owner);
            let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | menu_alignment();
            let command = TrackPopupMenuEx(menu.handle, flags, x, y, owner, std::ptr::null());
            // Lets the menu close correctly the next time it is opened (KB135788).
            PostMessageW(owner, WM_NULL, 0, 0);
            command
        };
        if command > 0 {
            let devices = menu.devices.clone();
            drop(menu);
            self.on_menu_command(command as usize, &devices);
        }
    }

    fn on_menu_command(&self, command: usize, devices: &[(Option<String>, String, Option<String>)]) {
        match command {
            ID_SHOW => self.show_popup(),
            ID_REFRESH => self.refresh(),
            ID_DEVICE_AUTO => self.select_device(None, None, None),
            c if (ID_DEVICE_FIRST..ID_DEVICE_FIRST + devices.len()).contains(&c) => {
                let (id, name, container) = &devices[c - ID_DEVICE_FIRST];
                self.select_device(id.as_deref(), Some(name), container.as_deref());
            }
            c if (ID_INTERVAL_FIRST..ID_INTERVAL_FIRST + INTERVALS.len()).contains(&c) => {
                self.settings.borrow_mut().poll_seconds = INTERVALS[c - ID_INTERVAL_FIRST];
                self.save_settings();
                self.restart_timer();
                self.update_popup();
            }
            c if (ID_COLOR_FIRST..ID_COLOR_FIRST + COLOR_VALUES.len()).contains(&c) => {
                self.settings.borrow_mut().icon_color = COLOR_VALUES[c - ID_COLOR_FIRST].into();
                self.save_settings();
                self.update_icon();
            }
            c if (ID_WEIGHT_FIRST..ID_WEIGHT_FIRST + WEIGHT_VALUES.len()).contains(&c) => {
                self.settings.borrow_mut().icon_weight = WEIGHT_VALUES[c - ID_WEIGHT_FIRST].into();
                self.save_settings();
                self.update_icon();
            }
            c if (ID_THEME_FIRST..ID_THEME_FIRST + THEME_VALUES.len()).contains(&c) => {
                let value = THEME_VALUES[c - ID_THEME_FIRST];
                self.settings.borrow_mut().theme = value.into();
                self.save_settings();
                theme::set_preference(value);
                self.popup.apply_theme();
            }
            ID_NOTIFY => {
                {
                    let mut settings = self.settings.borrow_mut();
                    settings.low_battery_notification = !settings.low_battery_notification;
                }
                self.save_settings();
            }
            ID_STARTUP => {
                if let Err(error) = startup::set_enabled(!startup::is_enabled()) {
                    applog::write(&format!("startup: {error}"));
                    self.message(&format!("自動起動の設定を変更できませんでした。\n{error}"), MessageKind::Warning);
                }
            }
            ID_DIAGNOSTICS => self.save_diagnostics(),
            ID_HELP => self.message(HELP_TEXT, MessageKind::Information),
            ID_EXIT => unsafe {
                DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }

    fn select_device(&self, id: Option<&str>, name: Option<&str>, container: Option<&str>) {
        {
            let mut settings = self.settings.borrow_mut();
            settings.preferred_device_id = id.unwrap_or("").into();
            settings.preferred_device_name = name.unwrap_or("").into();
            settings.preferred_device_container_id = container.unwrap_or("").into();
        }
        self.save_settings();
        self.apply_selection();
        self.refresh();
    }

    fn save_diagnostics(&self) {
        if self.saving_diagnostics.get() {
            return;
        }
        let Some(destination) = ask_save_path(self.hwnd) else { return };
        self.saving_diagnostics.set(true);
        let service = self.service.clone();
        let sender = self.diagnostics_tx.clone();
        let hwnd = self.hwnd as isize;
        std::thread::spawn(move || {
            let result = crate::worker::catch(|| {
                let report = format!(
                    "Mouse Battery Indicator {}.0 - {}\r\nLast battery scan:\r\n{}\r\n{}",
                    env!("CARGO_PKG_VERSION"),
                    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"),
                    service.diagnose(),
                    inventory::diagnose()
                );
                crate::app::write_utf8_bom(std::path::Path::new(&destination), &report).map_err(|e| e.to_string())
            });
            let error = match result {
                Ok(Ok(())) => None,
                Ok(Err(message)) | Err(message) => {
                    applog::write(&format!("diagnostics: {message}"));
                    Some(message)
                }
            };
            if sender.send(error).is_ok() {
                unsafe { PostMessageW(hwnd as HWND, WM_DIAGNOSTICS_DONE, 0, 0) };
            }
        });
    }

    fn on_diagnostics_done(&self) {
        let Ok(error) = self.diagnostics_rx.try_recv() else { return };
        self.saving_diagnostics.set(false);
        if let Some(message) = error {
            self.message(&format!("診断結果を保存できませんでした。\n{message}"), MessageKind::Warning);
        }
    }

    fn on_tray_message(&self, event: u32) {
        match event {
            // Decide at press time: pressing on the taskbar already deactivates and hides the popup.
            WM_LBUTTONDOWN => self.popup_open_at_press.set(self.popup.visible() || self.popup.just_auto_hidden()),
            WM_LBUTTONUP => self.toggle_popup(),
            NIN_KEYSELECT => self.show_popup(),
            WM_CONTEXTMENU => self.show_menu(),
            NIN_BALLOONUSERCLICK => self.show_popup(),
            _ => {}
        }
    }

    fn on_settings_changed(&self) {
        // Light/dark mode and accent color changes arrive here; the menu reads the theme when it opens.
        theme::refresh();
        self.update_icon();
        self.popup.apply_theme();
    }
}

fn menu_alignment() -> u32 {
    // Honor the user's "menus open to the left" handedness setting, as TrackPopupMenu callers should.
    if unsafe { GetSystemMetrics(SM_MENUDROPALIGNMENT) } != 0 {
        TPM_RIGHTALIGN
    } else {
        TPM_LEFTALIGN
    }
}

fn copy_into(target: &mut [u16], text: &[u16]) {
    let n = text.len().min(target.len() - 1);
    target[..n].copy_from_slice(&text[..n]);
    target[n] = 0;
}

fn escape(label: &str) -> String {
    label.replace('&', "&&")
}

/// The context menu, rebuilt each time it opens so check marks reflect the current settings.
struct Menu {
    handle: HMENU,
    devices: Vec<(Option<String>, String, Option<String>)>,
}

impl Menu {
    fn build(app: &Tray) -> Menu {
        let settings = app.settings.borrow().clone();
        let reading = app.reading.borrow().clone();
        let devices = app.devices.borrow().clone();
        unsafe {
            let menu = CreatePopupMenu();
            append(menu, ID_SHOW, "詳細を表示", false, true);
            append(menu, ID_REFRESH, "今すぐ更新", false, true);

            let device_menu = CreatePopupMenu();
            let has_preference = !settings.preferred_device_id.is_empty();
            append(device_menu, ID_DEVICE_AUTO, "自動", !has_preference, true);
            separator(device_menu);
            let reading_id = reading.as_ref().and_then(|r| r.device_id.as_deref());
            let mut entries = Vec::new();
            for (index, device) in devices.iter().enumerate() {
                let mut label = format!("{}  {}", device.device_name, service::level_text(Some(device)));
                if !device.connection.is_empty() {
                    label.push_str(&format!("  ({})", device.connection));
                }
                let checked = has_preference && reading.is_some() && opt_eq_ignore_case(device.device_id.as_deref(), reading_id);
                append(device_menu, ID_DEVICE_FIRST + index, &escape(&label), checked, true);
                entries.push((device.device_id.clone(), device.device_name.clone(), device.container_id.clone()));
            }
            let selected_present = devices.iter().any(|d| reading.is_some() && opt_eq_ignore_case(d.device_id.as_deref(), reading_id));
            if has_preference && !selected_present {
                append(device_menu, 0, &escape(&format!("{}  (未接続)", settings.preferred_device_name)), true, false);
            } else if devices.is_empty() {
                let label = if app.refreshing.get() { "確認中…" } else { "対応するマウスが見つかりません" };
                append(device_menu, 0, label, false, false);
            }
            submenu(menu, device_menu, "表示するマウス");
            separator(menu);

            let interval = CreatePopupMenu();
            for (i, seconds) in INTERVALS.iter().enumerate() {
                append(interval, ID_INTERVAL_FIRST + i, &format!("{seconds} 秒"), settings.poll_seconds == *seconds, true);
            }
            submenu(menu, interval, "更新間隔");

            let color = CreatePopupMenu();
            for (i, (value, label)) in COLOR_VALUES.iter().zip(COLOR_LABELS).enumerate() {
                append(color, ID_COLOR_FIRST + i, label, settings.icon_color == *value, true);
            }
            submenu(menu, color, "数字の色");

            let weight = CreatePopupMenu();
            for (i, (value, label)) in WEIGHT_VALUES.iter().zip(WEIGHT_LABELS).enumerate() {
                append(weight, ID_WEIGHT_FIRST + i, label, settings.icon_weight == *value, true);
            }
            submenu(menu, weight, "数字の太さ");

            let theme_menu = CreatePopupMenu();
            for (i, (value, label)) in THEME_VALUES.iter().zip(THEME_LABELS).enumerate() {
                append(theme_menu, ID_THEME_FIRST + i, label, settings.theme == *value, true);
            }
            submenu(menu, theme_menu, "テーマ");

            append(menu, ID_NOTIFY, "残量 20% 以下で通知", settings.low_battery_notification, true);
            append(menu, ID_STARTUP, "Windows 起動時に実行", startup::is_enabled(), true);
            separator(menu);
            append(menu, ID_DIAGNOSTICS, "診断結果を保存", false, !app.saving_diagnostics.get());
            append(menu, ID_HELP, "使い方", false, true);
            append(menu, ID_EXIT, "終了", false, true);
            Menu { handle: menu, devices: entries }
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        // Destroys the submenus too.
        unsafe { DestroyMenu(self.handle) };
    }
}

unsafe fn append(menu: HMENU, id: usize, label: &str, checked: bool, enabled: bool) {
    let text = wide(label);
    let mut flags = MF_STRING;
    if checked {
        flags |= MF_CHECKED;
    }
    if !enabled {
        flags |= MF_GRAYED;
    }
    AppendMenuW(menu, flags, id, text.as_ptr());
}

unsafe fn separator(menu: HMENU) {
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
}

unsafe fn submenu(menu: HMENU, child: HMENU, label: &str) {
    let text = wide(label);
    AppendMenuW(menu, MF_POPUP | MF_STRING, child as usize, text.as_ptr());
}

/// SaveFileDialog with the original title, filter and default name.
fn ask_save_path(owner: HWND) -> Option<String> {
    let mut file = [0u16; 1024];
    copy_into(&mut file, &"mouse-battery-diagnostics.txt".encode_utf16().collect::<Vec<_>>());
    let filter: Vec<u16> = "テキストファイル (*.txt)\0*.txt\0\0".encode_utf16().collect();
    let title = wide("診断結果を保存");
    let extension = wide("txt");
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.hwndOwner = owner;
    dialog.lpstrFilter = filter.as_ptr();
    dialog.nFilterIndex = 1;
    dialog.lpstrFile = file.as_mut_ptr();
    dialog.nMaxFile = file.len() as u32;
    dialog.lpstrTitle = title.as_ptr();
    dialog.lpstrDefExt = extension.as_ptr();
    dialog.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    unsafe { SetForegroundWindow(owner) };
    if unsafe { GetSaveFileNameW(&mut dialog) } == 0 {
        return None;
    }
    Some(from_wide(&file))
}

/// Waits for a second launch to signal the show event and forwards it to the window thread.
struct ShowListener {
    stop: OwnedHandle,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ShowListener {
    fn start(hwnd: HWND) -> ShowListener {
        let name = wide(crate::app::SHOW_EVENT_NAME);
        let show = OwnedHandle(unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) });
        let stop = OwnedHandle(unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) });
        let thread = (show.is_valid() && stop.is_valid()).then(|| {
            let stop_raw = stop.raw() as isize;
            let hwnd = hwnd as isize;
            std::thread::spawn(move || {
                let handles = [stop_raw as HANDLE, show.raw()];
                loop {
                    let result = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    if result != WAIT_OBJECT_0 + 1 {
                        break;
                    }
                    unsafe { PostMessageW(hwnd as HWND, WM_SHOW_POPUP, 0, 0) };
                }
            })
        });
        ShowListener { stop, thread }
    }
}

impl Drop for ShowListener {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            unsafe { SetEvent(self.stop.raw()) };
            let _ = thread.join();
        }
    }
}

unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(app) = tray() else { return DefWindowProcW(hwnd, msg, wparam, lparam) };
    match msg {
        WM_TRAY => {
            // NOTIFYICON_VERSION_4: the event is in the low word of lParam.
            app.on_tray_message((lparam & 0xFFFF) as u32);
            0
        }
        WM_SCAN_DONE => {
            app.on_scan_done();
            0
        }
        WM_SHOW_POPUP => {
            app.show_popup();
            0
        }
        WM_DIAGNOSTICS_DONE => {
            app.on_diagnostics_done();
            0
        }
        WM_TIMER if wparam == TIMER_ID => {
            app.refresh();
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                CMD_REFRESH => app.refresh(),
                CMD_SETTINGS => app.show_menu(),
                _ => {}
            }
            0
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            app.on_settings_changed();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMRESUMEAUTOMATIC as usize || wparam == PBT_APMRESUMESUSPEND as usize {
                app.refresh();
            }
            1
        }
        WM_ENDSESSION if wparam != 0 => {
            app.remove_icon();
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_ID);
            app.remove_icon();
            PostQuitMessage(0);
            0
        }
        m if m == app.taskbar_created && m != 0 => {
            // Explorer restarted: the icon has to be added again.
            app.icon_added.set(false);
            app.add_icon();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
