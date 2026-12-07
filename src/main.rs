//! Mouse Battery Indicator: shows a wireless mouse's battery level in the Windows notification area.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
// Providers and UI are Windows-only; on other hosts only the shared logic is built for tests.
#![cfg_attr(not(windows), allow(dead_code))]

mod applog;
mod history;
mod inventory;
mod logitech;
mod model;
#[cfg(windows)]
mod native;
mod razer;
mod service;
mod settings;
#[cfg(windows)]
mod ui;
mod windows_battery;
mod worker;
mod xenics;

pub const APP_NAME: &str = "Mouse Battery Indicator";

#[cfg(windows)]
fn main() {
    std::process::exit(app::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("{APP_NAME} runs on Windows only.");
    std::process::exit(1);
}

#[cfg(windows)]
mod app {
    use crate::model::BatteryScan;
    use crate::native::{wide, OwnedHandle};
    use crate::service::{self, MouseBatteryService};
    use crate::settings::AppSettings;
    use crate::{applog, inventory, APP_NAME};
    use std::path::PathBuf;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::{CreateMutexW, OpenEventW, ReleaseMutex, SetEvent, EVENT_MODIFY_STATE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

    pub const INSTANCE_NAME: &str = "Local\\ViperV3BatteryIndicator.Instance";
    pub const SHOW_EVENT_NAME: &str = "Local\\ViperV3BatteryIndicator.Show";

    pub fn run() -> i32 {
        applog::install_panic_hook();
        let args: Vec<String> = std::env::args().skip(1).collect();
        let result = std::panic::catch_unwind(|| run_inner(&args));
        match result {
            Ok(Ok(code)) => code,
            Ok(Err(message)) => {
                applog::write(&message);
                if args.is_empty() || args[0] == "--show" {
                    crate::ui::message_box(&format!("起動できませんでした。\n{message}"), crate::ui::MessageKind::Error);
                }
                1
            }
            Err(_) => {
                if args.is_empty() || args[0] == "--show" {
                    crate::ui::message_box("起動できませんでした。", crate::ui::MessageKind::Error);
                }
                1
            }
        }
    }

    fn run_inner(args: &[String]) -> Result<i32, String> {
        if args.first().map(String::as_str) == Some("--diagnose") {
            let destination = match args.get(1) {
                Some(path) => std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path)),
                None => std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("diagnostics.txt")))
                    .unwrap_or_else(|| PathBuf::from("diagnostics.txt")),
            };
            return diagnose(&destination);
        }
        if args.len() == 2 && args[0] == "--capture" {
            let service = MouseBatteryService::new();
            let scan = service.scan();
            let settings = AppSettings::load();
            let reading = select(&scan, &settings);
            let path = std::path::absolute(&args[1]).unwrap_or_else(|_| PathBuf::from(&args[1]));
            crate::ui::popup::save_preview(&reading, settings.poll_seconds, &settings.theme, &path)?;
            return Ok(0);
        }

        // Sign-in and the installer start quietly; opening the app from the Start menu shows the details.
        let background = args.iter().any(|a| a == "--background");
        let name = wide(INSTANCE_NAME);
        let instance = OwnedHandle(unsafe { CreateMutexW(null(), 1, name.as_ptr()) });
        let is_first = instance.is_valid() && unsafe { GetLastError() } != ERROR_ALREADY_EXISTS;
        if !is_first {
            if background {
                return Ok(0);
            }
            // This launch owns the foreground right; pass it on so the running instance can activate its popup.
            unsafe { AllowSetForegroundWindow(ASFW_ANY) };
            let event_name = wide(SHOW_EVENT_NAME);
            let event = OwnedHandle(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr()) });
            if event.is_valid() {
                unsafe { SetEvent(event.raw()) };
            }
            return Ok(0);
        }
        let code = crate::ui::tray::run(!background);
        unsafe { ReleaseMutex(instance.raw()) };
        code
    }

    pub fn select(scan: &BatteryScan, settings: &AppSettings) -> crate::model::BatteryReading {
        service::select(
            &scan.readings,
            Some(&settings.preferred_device_id),
            None,
            Some(&settings.preferred_device_name),
            Some(&settings.preferred_device_container_id),
        )
    }

    fn diagnose(destination: &std::path::Path) -> Result<i32, String> {
        let service = MouseBatteryService::new();
        let scan = service.scan();
        let settings = AppSettings::load();
        let reading = select(&scan, &settings);
        let mut report = format!(
            "Mouse Battery - {}\r\nConnected: {}\r\nDevice: {}\r\nBattery: {}\r\nCharging: {}\r\nConnection: {}\r\nDetail: {}\r\nDetected devices: {}\r\n\r\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            if reading.connected { "True" } else { "False" },
            reading.device_name,
            service::level_text(Some(&reading)),
            match reading.is_charging {
                Some(true) => "True",
                Some(false) => "False",
                None => "unknown",
            },
            reading.connection,
            reading.detail,
            scan.readings.len()
        );
        for device in &scan.readings {
            report.push_str(&format!("{} | {} | {}\r\n", device.device_name, service::level_text(Some(device)), device.connection));
        }
        report.push_str("\r\n");
        report.push_str(&service.diagnose());
        report.push_str("\r\n");
        report.push_str(&inventory::diagnose());
        write_utf8_bom(destination, &report).map_err(|e| e.to_string())?;
        Ok(if reading.connected && reading.percentage.is_some() { 0 } else { 2 })
    }

    pub fn write_utf8_bom(path: &std::path::Path, text: &str) -> std::io::Result<()> {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(text.as_bytes());
        std::fs::write(path, bytes)
    }

    #[allow(dead_code)]
    pub fn app_name() -> &'static str {
        APP_NAME
    }
}
