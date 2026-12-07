use chrono::{DateTime, Local};

/// One mouse as reported by a provider. Field meanings match the former C# `BatteryReading`.
#[derive(Clone, Debug, PartialEq)]
pub struct BatteryReading {
    pub connected: bool,
    pub percentage: Option<i32>,
    pub is_charging: Option<bool>,
    pub device_name: String,
    pub connection: String,
    pub detail: String,
    pub timestamp: DateTime<Local>,
    pub device_id: Option<String>,
    pub provider: String,
    pub container_id: Option<String>,
    pub battery_level_text: Option<String>,
    pub is_approximate: bool,
}

impl Default for BatteryReading {
    fn default() -> Self {
        BatteryReading {
            connected: false,
            percentage: None,
            is_charging: None,
            device_name: String::new(),
            connection: String::new(),
            detail: String::new(),
            timestamp: Local::now(),
            device_id: None,
            provider: String::new(),
            container_id: None,
            battery_level_text: None,
            is_approximate: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct BatteryScan {
    pub readings: Vec<BatteryReading>,
    pub diagnostic: String,
}

impl BatteryScan {
    pub fn diagnostic(message: impl Into<String>) -> Self {
        BatteryScan { readings: Vec::new(), diagnostic: message.into() }
    }
}

/// Case-insensitive comparison for Windows paths and identifiers (ASCII + Unicode lower).
pub fn eq_ignore_case(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

pub fn opt_eq_ignore_case(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => eq_ignore_case(a, b),
        _ => false,
    }
}

/// Parses a GUID in the forms `Guid.TryParse` accepts most commonly ("D", "N", "B", "P")
/// and returns it in lower-case "D" format.
pub fn normalize_guid(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    let inner = value
        .strip_prefix('{')
        .and_then(|v| v.strip_suffix('}'))
        .or_else(|| value.strip_prefix('(').and_then(|v| v.strip_suffix(')')))
        .unwrap_or(value);
    let hex: String = if inner.len() == 36 {
        let bytes = inner.as_bytes();
        if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
            return None;
        }
        inner.chars().filter(|c| *c != '-').collect()
    } else if inner.len() == 32 && inner == value {
        inner.to_string()
    } else {
        return None;
    };
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_lowercase();
    Some(format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]))
}

/// A non-empty GUID in "D" format, or None (matches `Guid.TryParse(..) && id != Guid.Empty`).
pub fn non_empty_guid(value: Option<&str>) -> Option<String> {
    normalize_guid(value).filter(|g| g != "00000000-0000-0000-0000-000000000000")
}

/// Formats 16 raw GUID bytes (Windows little-endian layout) in "D" format.
pub fn guid_from_bytes(b: &[u8; 16]) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// `Char.IsControl` for UTF-16 code points as .NET defines it (Cc category).
pub fn is_control(c: char) -> bool {
    c.is_control()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_parsing() {
        assert_eq!(
            normalize_guid(Some("{8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C}")).as_deref(),
            Some("8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c")
        );
        assert_eq!(
            normalize_guid(Some("8c7ed2063f8a4827b3abae9e1faefc6c")).as_deref(),
            Some("8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c")
        );
        assert!(normalize_guid(Some("not-a-guid")).is_none());
        assert!(non_empty_guid(Some("00000000-0000-0000-0000-000000000000")).is_none());
        let bytes = [0x06, 0xd2, 0x7e, 0x8c, 0x8a, 0x3f, 0x27, 0x48, 0xb3, 0xab, 0xae, 0x9e, 0x1f, 0xae, 0xfc, 0x6c];
        assert_eq!(guid_from_bytes(&bytes), "8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c");
    }
}
