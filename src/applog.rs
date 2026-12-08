//! %LOCALAPPDATA%\MouseBatteryIndicator\app.log for unexpected errors.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Mutex;

static SYNC: Mutex<()> = Mutex::new(());

pub fn write(message: &str) {
    let _guard = SYNC.lock().unwrap_or_else(|e| e.into_inner());
    let folder = crate::settings::data_directory();
    if fs::create_dir_all(&folder).is_err() {
        return;
    }
    let path = folder.join("app.log");
    if fs::metadata(&path).map(|m| m.len() > 262_144).unwrap_or(false) {
        let _ = fs::remove_file(&path);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = write!(file, "{} {}\r\n", chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"), message);
    }
}

/// Logs panics (the WinForms version logged unhandled exceptions).
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write(&format!("panic: {info}"));
        previous(info);
    }));
}
