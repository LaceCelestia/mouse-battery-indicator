//! settings.xml, compatible with files written by the C# version (XmlSerializer),
//! plus the per-user startup registration.

use crate::model::non_empty_guid;
use quick_xml::events::Event;
use quick_xml::Reader;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const ROOT: &str = "ViperV3BatteryIndicatorSettings";

#[derive(Clone, Debug, PartialEq)]
pub struct AppSettings {
    pub poll_seconds: i32,
    pub icon_color: String,
    pub icon_weight: String,
    pub theme: String,
    pub low_battery_notification: bool,
    pub preferred_device_id: String,
    pub preferred_device_name: String,
    pub preferred_device_container_id: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            poll_seconds: 60,
            icon_color: "auto".into(),
            icon_weight: "normal".into(),
            theme: "auto".into(),
            low_battery_notification: true,
            preferred_device_id: String::new(),
            preferred_device_name: String::new(),
            preferred_device_container_id: String::new(),
        }
    }
}

pub fn local_app_data() -> PathBuf {
    if let Some(path) = std::env::var_os("LOCALAPPDATA").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|p| !p.is_empty()) {
        return PathBuf::from(profile).join("AppData").join("Local");
    }
    std::env::temp_dir()
}

pub fn data_directory() -> PathBuf {
    local_app_data().join("MouseBatteryIndicator")
}

#[derive(Debug)]
pub enum LoadError {
    /// The file is not a valid settings document; it is set aside and defaults are used.
    Corrupt,
    Io,
}

impl AppSettings {
    pub fn load() -> AppSettings {
        Self::load_from_directories(&data_directory(), &local_app_data().join("ViperV3BatteryIndicator"))
    }

    pub fn load_from_directories(directory: &Path, legacy_directory: &Path) -> AppSettings {
        let mut path = directory.join("settings.xml");
        let migrate = !path.exists();
        if migrate {
            path = legacy_directory.join("settings.xml");
        }
        if !path.exists() {
            return AppSettings::default();
        }
        match fs::read(&path).map_err(|_| LoadError::Io).and_then(|bytes| Self::parse(&bytes)) {
            Ok(mut settings) => {
                settings.sanitize();
                if migrate {
                    let _ = settings.save_to_directory(directory);
                }
                settings
            }
            Err(LoadError::Corrupt) => {
                preserve_corrupt(&path);
                AppSettings::default()
            }
            Err(LoadError::Io) => AppSettings::default(),
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<AppSettings, LoadError> {
        if bytes.len() > 65536 * 4 {
            return Err(LoadError::Corrupt);
        }
        let text = match bytes {
            [0xEF, 0xBB, 0xBF, rest @ ..] => std::str::from_utf8(rest).map_err(|_| LoadError::Corrupt)?.to_string(),
            [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes)?,
            [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes)?,
            _ => std::str::from_utf8(bytes).map_err(|_| LoadError::Corrupt)?.to_string(),
        };
        if text.chars().count() > 65536 {
            return Err(LoadError::Corrupt);
        }
        let mut reader = Reader::from_str(&text);
        let mut settings = AppSettings::default();
        let mut depth = 0usize;
        let mut root_seen = false;
        let mut current: Option<String> = None;
        let mut value = String::new();
        loop {
            match reader.read_event().map_err(|_| LoadError::Corrupt)? {
                Event::DocType(_) => return Err(LoadError::Corrupt),
                Event::Start(e) => {
                    let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                    depth += 1;
                    if depth == 1 {
                        if name != ROOT || root_seen {
                            return Err(LoadError::Corrupt);
                        }
                        root_seen = true;
                    } else if depth == 2 {
                        current = Some(name);
                        value.clear();
                    }
                }
                Event::Empty(e) => {
                    let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                    if depth == 0 {
                        if name != ROOT || root_seen {
                            return Err(LoadError::Corrupt);
                        }
                        root_seen = true;
                    } else if depth == 1 {
                        settings.assign(&name, "")?;
                    }
                }
                Event::Text(t) if depth == 2 => {
                    let raw = t.decode().map_err(|_| LoadError::Corrupt)?;
                    let unescaped = quick_xml::escape::unescape(&raw).map_err(|_| LoadError::Corrupt)?;
                    value.push_str(&unescaped);
                }
                Event::CData(t) if depth == 2 => {
                    value.push_str(&String::from_utf8_lossy(&t.into_inner()));
                }
                Event::GeneralRef(r) if depth == 2 => {
                    let name = r.decode().map_err(|_| LoadError::Corrupt)?;
                    let entity = format!("&{name};");
                    let resolved = quick_xml::escape::unescape(&entity).map_err(|_| LoadError::Corrupt)?;
                    value.push_str(&resolved);
                }
                Event::End(_) => {
                    if depth == 2 {
                        if let Some(name) = current.take() {
                            settings.assign(&name, &value)?;
                        }
                    }
                    depth = depth.checked_sub(1).ok_or(LoadError::Corrupt)?;
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if !root_seen || depth != 0 {
            return Err(LoadError::Corrupt);
        }
        Ok(settings)
    }

    fn assign(&mut self, name: &str, value: &str) -> Result<(), LoadError> {
        match name {
            "PollSeconds" => self.poll_seconds = value.trim().parse().map_err(|_| LoadError::Corrupt)?,
            "IconColor" => self.icon_color = value.to_string(),
            "IconWeight" => self.icon_weight = value.to_string(),
            "Theme" => self.theme = value.to_string(),
            "LowBatteryNotification" => {
                self.low_battery_notification = match value.trim() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => return Err(LoadError::Corrupt),
                }
            }
            "PreferredDeviceId" => self.preferred_device_id = value.to_string(),
            "PreferredDeviceName" => self.preferred_device_name = value.to_string(),
            "PreferredDeviceContainerId" => self.preferred_device_container_id = value.to_string(),
            _ => {}
        }
        Ok(())
    }

    pub fn sanitize(&mut self) {
        self.preferred_device_id = self.preferred_device_id.trim().to_string();
        self.preferred_device_name = self.preferred_device_name.trim().to_string();
        self.preferred_device_container_id = non_empty_guid(Some(&self.preferred_device_container_id)).unwrap_or_default();
        if self.preferred_device_id.encode_utf16().count() > 2048 {
            self.preferred_device_id.clear();
        }
        if self.preferred_device_name.encode_utf16().count() > 128 {
            let mut truncated = String::new();
            let mut units = 0;
            for c in self.preferred_device_name.chars() {
                if units + c.len_utf16() > 128 {
                    break;
                }
                units += c.len_utf16();
                truncated.push(c);
            }
            self.preferred_device_name = truncated;
        }
        if ![15, 30, 60, 120].contains(&self.poll_seconds) {
            self.poll_seconds = 60;
        }
        let color = self.icon_color.trim().to_lowercase();
        self.icon_color = if ["green", "white", "black"].contains(&color.as_str()) { color } else { "auto".into() };
        let weight = self.icon_weight.trim().to_lowercase();
        self.icon_weight = if weight == "light" || weight == "bold" { weight } else { "normal".into() };
        let theme = self.theme.trim().to_lowercase();
        self.theme = if theme == "light" || theme == "dark" { theme } else { "auto".into() };
    }

    /// The same layout XmlSerializer produced, so older versions can still read it.
    pub fn to_xml(&self) -> String {
        fn element(name: &str, value: &str) -> String {
            if value.is_empty() {
                format!("  <{name} />\r\n")
            } else {
                format!("  <{name}>{}</{name}>\r\n", escape(value))
            }
        }
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n");
        xml.push_str(&format!(
            "<{ROOT} xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\">\r\n"
        ));
        xml.push_str(&element("PollSeconds", &self.poll_seconds.to_string()));
        xml.push_str(&element("IconColor", &self.icon_color));
        xml.push_str(&element("IconWeight", &self.icon_weight));
        xml.push_str(&element("Theme", &self.theme));
        xml.push_str(&element("LowBatteryNotification", if self.low_battery_notification { "true" } else { "false" }));
        xml.push_str(&element("PreferredDeviceId", &self.preferred_device_id));
        xml.push_str(&element("PreferredDeviceName", &self.preferred_device_name));
        xml.push_str(&element("PreferredDeviceContainerId", &self.preferred_device_container_id));
        xml.push_str(&format!("</{ROOT}>"));
        xml
    }

    pub fn save(&mut self) -> std::io::Result<()> {
        self.save_to_directory(&data_directory())
    }

    pub fn save_to_directory(&mut self, directory: &Path) -> std::io::Result<()> {
        self.sanitize();
        fs::create_dir_all(directory)?;
        let path = directory.join("settings.xml");
        let temporary = directory.join(format!("settings.{}.tmp", unique_suffix()));
        let result = (|| {
            let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
            file.write_all(&[0xEF, 0xBB, 0xBF])?;
            file.write_all(self.to_xml().as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, &path)
        })();
        let _ = fs::remove_file(&temporary);
        result
    }
}

fn utf16(bytes: &[u8], convert: fn([u8; 2]) -> u16) -> Result<String, LoadError> {
    if bytes.len() % 2 != 0 {
        return Err(LoadError::Corrupt);
    }
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| convert([c[0], c[1]])).collect();
    String::from_utf16(&units).map_err(|_| LoadError::Corrupt)
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            c if (c as u32) < 0x20 && c != '\n' && c != '\t' => out.push_str(&format!("&#x{:X};", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn unique_suffix() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}{:x}", std::process::id(), nanos)
}

fn preserve_corrupt(path: &Path) {
    let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S%3f");
    if let Some(parent) = path.parent() {
        let _ = fs::rename(path, parent.join(format!("settings.corrupt.{stamp}.xml")));
    }
}

#[cfg(windows)]
pub mod startup {
    //! HKCU\...\Run entry. The value names are kept from earlier versions.
    use crate::native::wide;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::*;

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE_NAME: &str = "MouseBatteryIndicator";
    const LEGACY_VALUE_NAME: &str = "ViperV3BatteryIndicator";

    fn executable() -> String {
        std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn startup_command() -> String {
        format!("\"{}\" --background", executable())
    }

    fn legacy_command() -> String {
        let exe = std::path::PathBuf::from(executable());
        let legacy = exe.with_file_name("ViperV3BatteryIndicator.exe");
        format!("\"{}\" --background", legacy.to_string_lossy())
    }

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn open(write: bool) -> Option<Key> {
        let mut key: HKEY = null_mut();
        let path = wide(RUN_KEY);
        let access = if write { KEY_READ | KEY_SET_VALUE } else { KEY_READ };
        (unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, access, &mut key) } == ERROR_SUCCESS).then_some(Key(key))
    }

    fn read(key: &Key, name: &str) -> Option<String> {
        let name = wide(name);
        let mut kind = 0u32;
        let mut size = 0u32;
        if unsafe { RegQueryValueExW(key.0, name.as_ptr(), null_mut(), &mut kind, null_mut(), &mut size) } != ERROR_SUCCESS
            || (kind != REG_SZ && kind != REG_EXPAND_SZ)
            || size > 65536
        {
            return None;
        }
        let mut buffer = vec![0u16; (size as usize).div_ceil(2) + 1];
        if unsafe { RegQueryValueExW(key.0, name.as_ptr(), null_mut(), &mut kind, buffer.as_mut_ptr() as *mut u8, &mut size) }
            != ERROR_SUCCESS
        {
            return None;
        }
        Some(crate::native::from_wide(&buffer))
    }

    fn same(a: Option<&str>, b: &str) -> bool {
        a.is_some_and(|a| a.to_lowercase() == b.to_lowercase())
    }

    pub fn is_enabled() -> bool {
        let Some(key) = open(false) else { return false };
        let command = startup_command();
        same(read(&key, VALUE_NAME).as_deref(), &command) || same(read(&key, LEGACY_VALUE_NAME).as_deref(), &command)
    }

    pub fn set_enabled(enabled: bool) -> Result<(), String> {
        if enabled {
            let mut key: HKEY = null_mut();
            let path = wide(RUN_KEY);
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ | KEY_SET_VALUE,
                    std::ptr::null(),
                    &mut key,
                    null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                return Err("Windows startup registry key is unavailable.".into());
            }
            let key = Key(key);
            let name = wide(VALUE_NAME);
            let value = wide(&startup_command());
            let status = unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, value.as_ptr() as *const u8, (value.len() * 2) as u32) };
            if status != ERROR_SUCCESS {
                return Err(crate::native::error_message(status));
            }
            remove_legacy(&key);
        } else if let Some(key) = open(true) {
            if same(read(&key, VALUE_NAME).as_deref(), &startup_command()) {
                let name = wide(VALUE_NAME);
                unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
            }
            remove_legacy(&key);
        }
        Ok(())
    }

    fn remove_legacy(key: &Key) {
        let value = read(key, LEGACY_VALUE_NAME);
        if same(value.as_deref(), &startup_command()) || same(value.as_deref(), &legacy_command()) {
            let name = wide(LEGACY_VALUE_NAME);
            unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("MouseBatterySettingsTest-{name}-{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn legacy_xml_and_round_trip() {
        let xml = "<ViperV3BatteryIndicatorSettings><PollSeconds>30</PollSeconds><IconColor>white</IconColor><IconWeight>bold</IconWeight><LowBatteryNotification>false</LowBatteryNotification></ViperV3BatteryIndicatorSettings>";
        let mut old = AppSettings::parse(xml.as_bytes()).unwrap();
        assert_eq!((old.preferred_device_id.as_str(), old.preferred_device_name.as_str()), ("", ""));
        assert_eq!(
            (old.poll_seconds, old.icon_color.as_str(), old.icon_weight.as_str(), old.low_battery_notification),
            (30, "white", "bold", false)
        );
        old.preferred_device_id = "logitech:device&slot1".into();
        old.preferred_device_name = "Mouse & Trackball <2>".into();
        let saved = AppSettings::parse(old.to_xml().as_bytes()).unwrap();
        assert_eq!(saved, old);
        // A file written by .NET XmlSerializer (with BOM, namespaces and empty elements).
        let dotnet = "\u{FEFF}<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<ViperV3BatteryIndicatorSettings xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\">\r\n  <PollSeconds>15</PollSeconds>\r\n  <IconColor>green</IconColor>\r\n  <IconWeight>normal</IconWeight>\r\n  <Theme>dark</Theme>\r\n  <LowBatteryNotification>true</LowBatteryNotification>\r\n  <PreferredDeviceId>razer:abc</PreferredDeviceId>\r\n  <PreferredDeviceName>Razer Viper V3 Pro</PreferredDeviceName>\r\n  <PreferredDeviceContainerId />\r\n</ViperV3BatteryIndicatorSettings>";
        let parsed = AppSettings::parse(dotnet.as_bytes()).unwrap();
        assert_eq!(parsed.poll_seconds, 15);
        assert_eq!(parsed.theme, "dark");
        assert_eq!(parsed.preferred_device_name, "Razer Viper V3 Pro");
        assert!(AppSettings::parse(b"<Other />").is_err());
        assert!(
            AppSettings::parse(b"<ViperV3BatteryIndicatorSettings><PollSeconds>x</PollSeconds></ViperV3BatteryIndicatorSettings>").is_err()
        );
        assert!(AppSettings::parse(b"<!DOCTYPE x [<!ENTITY a 'b'>]><ViperV3BatteryIndicatorSettings />").is_err());
    }

    #[test]
    fn migration() {
        let temporary = temp_dir("migrate");
        let legacy = temporary.join("old");
        let current = temporary.join("new");
        fs::create_dir_all(&legacy).unwrap();
        let old_file = legacy.join("settings.xml");
        let xml = "<ViperV3BatteryIndicatorSettings><PollSeconds>30</PollSeconds><IconColor>white</IconColor><IconWeight>bold</IconWeight><LowBatteryNotification>false</LowBatteryNotification><PreferredDeviceId>razer:one</PreferredDeviceId><PreferredDeviceName>Saved Mouse</PreferredDeviceName></ViperV3BatteryIndicatorSettings>";
        fs::write(&old_file, xml).unwrap();
        let migrated = AppSettings::load_from_directories(&current, &legacy);
        assert_eq!((migrated.poll_seconds, migrated.icon_color.as_str(), migrated.icon_weight.as_str()), (30, "white", "bold"));
        assert_eq!(migrated.theme, "auto");
        assert!(!migrated.low_battery_notification && migrated.preferred_device_id == "razer:one");
        assert!(current.join("settings.xml").exists());
        assert_eq!(fs::read_to_string(&old_file).unwrap(), xml);
        let mut changed = migrated.clone();
        changed.poll_seconds = 120;
        changed.theme = "dark".into();
        changed.save_to_directory(&current).unwrap();
        let reloaded = AppSettings::load_from_directories(&current, &legacy);
        assert_eq!(reloaded.poll_seconds, 120);
        assert_eq!(reloaded.theme, "dark");
        fs::write(current.join("settings.xml"), xml.replace("</ViperV3", "<Theme>purple</Theme></ViperV3")).unwrap();
        assert_eq!(AppSettings::load_from_directories(&current, &legacy).theme, "auto");
        assert_eq!(AppSettings::load_from_directories(&temporary.join("absent"), &temporary.join("also-absent")).poll_seconds, 60);
        fs::write(current.join("settings.xml"), "<broken").unwrap();
        assert_eq!(AppSettings::load_from_directories(&current, &legacy), AppSettings::default());
        assert!(fs::read_dir(&current).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("settings.corrupt.")));
        let _ = fs::remove_dir_all(&temporary);
    }

    #[test]
    fn sanitize() {
        let mut s = AppSettings {
            poll_seconds: 45,
            icon_color: " GREEN ".into(),
            icon_weight: "heavy".into(),
            theme: "Dark".into(),
            preferred_device_container_id: "{3D0A6AD9-7C5D-4C26-B2C0-15A40CE74294}".into(),
            preferred_device_name: "あ".repeat(200),
            ..Default::default()
        };
        s.sanitize();
        assert_eq!(s.poll_seconds, 60);
        assert_eq!(s.icon_color, "green");
        assert_eq!(s.icon_weight, "normal");
        assert_eq!(s.theme, "dark");
        assert_eq!(s.preferred_device_container_id, "3d0a6ad9-7c5d-4c26-b2c0-15a40ce74294");
        assert_eq!(s.preferred_device_name.chars().count(), 128);
    }
}
