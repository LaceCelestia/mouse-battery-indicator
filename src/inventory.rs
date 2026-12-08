//! Diagnostic HID metadata only. No input reports are consumed and no output or
//! feature report is sent, even for devices whose protocol is unknown.

use crate::model::is_control;

#[derive(Clone, Debug, Default)]
pub struct HidInventoryEntry {
    pub group: usize,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_length: u16,
    pub output_length: u16,
    pub feature_length: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub has_caps: bool,
}

pub fn format_entry(entry: &HidInventoryEntry) -> String {
    let line = format!(
        "Group {:02} | VID:PID {:04X}:{:04X} | Manufacturer: {} | Product: {}",
        entry.group,
        entry.vendor_id,
        entry.product_id,
        clean_label(entry.manufacturer.as_deref()),
        clean_label(entry.product.as_deref())
    );
    if !entry.has_caps {
        return line + " | HID capabilities unavailable";
    }
    line + &format!(
        " | Usage {:04X}/{:04X} | Input {}, Output {}, Feature {} bytes",
        entry.usage_page, entry.usage, entry.input_length, entry.output_length, entry.feature_length
    )
}

pub fn clean_label(text: Option<&str>) -> String {
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else { return "(unavailable)".into() };
    let mut clean = String::new();
    let mut count = 0;
    for c in text.chars() {
        if c == '\0' {
            break;
        }
        // Keep each USB descriptor on one line and prevent delimiter injection.
        clean.push(if is_control(c) || c == '|' || c == '\u{2028}' || c == '\u{2029}' { ' ' } else { c });
        count += c.len_utf16();
        if count >= 128 {
            break;
        }
    }
    let result = clean.trim();
    if result.is_empty() {
        "(unavailable)".into()
    } else {
        result.to_string()
    }
}

#[cfg(windows)]
pub use native_inventory::diagnose;

#[cfg(not(windows))]
pub fn diagnose() -> String {
    "HID inventory: Windows only.".into()
}

#[cfg(windows)]
mod native_inventory {
    use super::*;
    use crate::native::*;
    use crate::worker::{catch, Outcome, SingleFlight};
    use std::collections::HashMap;
    use std::fmt::Write;
    use std::time::{Duration, Instant};

    const BUDGET: Duration = Duration::from_millis(2000);
    // A driver can hang even during metadata queries. Leave at most one worker
    // alive and never wait beyond the diagnostic's caller budget.
    static FLIGHT: SingleFlight<String> = SingleFlight::new();

    pub fn diagnose() -> String {
        match FLIGHT.run(BUDGET, || {
            // Panic messages are not reported: they could contain local paths.
            catch(collect).unwrap_or_else(|_| "HID inventory failed (panic).".into())
        }) {
            Outcome::Done(text) => text,
            Outcome::Busy => "HID inventory: previous metadata query is still pending.".into(),
            Outcome::TimedOut => "HID inventory: metadata query timed out; retry after it finishes.".into(),
        }
    }

    fn collect() -> String {
        let clock = Instant::now();
        let mut report = String::from("Present HID metadata (read-only; anonymous physical groups):\r\n");
        let mut groups: HashMap<String, usize> = HashMap::new();
        let mut count = 0;
        let mut unavailable = 0;
        let outcome = for_each_hid_interface(clock, Some(BUDGET), |step| {
            let interface = match step {
                EnumStep::Unavailable => {
                    unavailable += 1;
                    return true;
                }
                EnumStep::Interface(i) => i,
            };
            // Zero desired access permits descriptor queries only.
            let handle = open_device(&interface.path, 0, false);
            if !handle.is_valid() {
                unavailable += 1;
                return true;
            }
            let Some(attributes) = attributes(&handle) else {
                unavailable += 1;
                return true;
            };
            let product = product_string(&handle, 256);
            let manufacturer = manufacturer_string(&handle, 256);
            // Container GUIDs are used only to associate collections;
            // serial numbers, instance paths and GUIDs are not logged.
            let group_key = interface.container_id.clone().unwrap_or_else(|| format!("interface:{}", interface.index)).to_lowercase();
            let next = groups.len() + 1;
            let group = *groups.entry(group_key).or_insert(next);
            let mut item = HidInventoryEntry {
                group,
                vendor_id: attributes.vendor_id,
                product_id: attributes.product_id,
                manufacturer: Some(manufacturer),
                product: Some(product),
                ..Default::default()
            };
            if let Some(caps) = Preparsed::get(&handle).and_then(|p| p.caps()) {
                item.has_caps = true;
                item.usage_page = caps.usage_page;
                item.usage = caps.usage;
                item.input_length = caps.input_length;
                item.output_length = caps.output_length;
                item.feature_length = caps.feature_length;
            }
            report.push_str(&format_entry(&item));
            report.push_str("\r\n");
            count += 1;
            true
        });
        if outcome.is_err() && count == 0 && unavailable == 0 {
            return "HID inventory: SetupAPI unavailable.".into();
        }
        let _ = write!(report, "HID collections: {count}; unavailable metadata: {unavailable}.");
        if clock.elapsed() >= BUDGET {
            report.push_str(" Enumeration time limit reached; inventory may be incomplete.");
        }
        report.push_str("\r\n");
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        let mut item = HidInventoryEntry {
            group: 2,
            vendor_id: 0x1532,
            product_id: 0x00C1,
            manufacturer: Some("Razer".into()),
            product: Some("Razer Viper V3 Pro".into()),
            has_caps: true,
            usage_page: 1,
            usage: 2,
            input_length: 17,
            output_length: 0,
            feature_length: 91,
        };
        let line = format_entry(&item);
        assert!(line.contains("Group 02") && line.contains("VID:PID 1532:00C1"));
        assert!(line.contains("Manufacturer: Razer") && line.contains("Product: Razer Viper V3 Pro"));
        assert!(line.contains("Usage 0001/0002") && line.contains("Input 17, Output 0, Feature 91 bytes"));
        item.has_caps = false;
        assert!(format_entry(&item).contains("HID capabilities unavailable") && !format_entry(&item).contains("Feature 91"));
        assert_eq!(clean_label(None), "(unavailable)");
        assert_eq!(clean_label(Some(" \r\n ")), "(unavailable)");
        assert_eq!(clean_label(Some("Mouse\r\nInjected | Field\u{2028}Next")), "Mouse  Injected   Field Next");
        assert_eq!(clean_label(Some("Mouse\0trailing-buffer")), "Mouse");
        assert_eq!(clean_label(Some(&"A".repeat(1024))).len(), 128);
    }
}
