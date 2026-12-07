//! Xenics TITAN GE AIR (experimental).
//!
//! Only the battery query found in the manufacturer's GE AIR software is
//! implemented. No pairing, authentication or configuration command is sent.
//! See docs/xenics-protocol.md.

use crate::model::{is_control, non_empty_guid, BatteryScan};

pub const SCAN_BUDGET_MS: u64 = 3500;
/// HID_IN_CTL_CODE(100), Microsoft hidclass.h.
pub const SET_FEATURE_IOCTL: u32 = 0x000B_0191;

pub fn supported(vendor: u16, product: u16) -> bool {
    vendor == 0x25A7 && (product == 0xFA7B || product == 0xFA7C)
}

pub fn battery_request() -> [u8; 17] {
    let mut request = [0u8; 17];
    request[0] = 0x08;
    request[1] = 0x04;
    request[16] = 0x49;
    request
}

pub fn is_battery_response(packet: Option<&[u8]>) -> bool {
    matches!(packet, Some(p) if p.len() == 17 && p[0] == 0x09 && p[1] == 0x04)
}

/// Returns (percentage, charging).
pub fn parse_response(packet: Option<&[u8]>) -> Result<(i32, bool), String> {
    if !is_battery_response(packet) {
        return Err("残量の応答形式が一致しません。".into());
    }
    let packet = packet.unwrap();
    if packet[2] != 0 {
        return Err(format!("マウスが残量を返しません (status {:02X}).", packet[2]));
    }
    if packet[6] > 100 {
        return Err("残量が有効な範囲外です。".into());
    }
    Ok((packet[6] as i32, packet[7] != 0))
}

pub fn container(value: Option<&str>) -> Option<String> {
    non_empty_guid(value)
}

#[derive(Clone, Debug, Default)]
pub struct XenicsEndpoint {
    pub path: String,
    pub container_id: Option<String>,
    pub product: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub input_length: u16,
    pub feature_length: u16,
    pub has_input09: bool,
    pub has_feature08: bool,
}

#[derive(Clone, Debug)]
pub struct XenicsRoute {
    pub feature: XenicsEndpoint,
    pub input: XenicsEndpoint,
    pub device_id: String,
}

pub fn create_routes(source: &[XenicsEndpoint]) -> Vec<XenicsRoute> {
    let endpoints: Vec<&XenicsEndpoint> =
        source.iter().filter(|e| !e.path.trim().is_empty() && supported(e.vendor_id, e.product_id) && e.usage_page >= 0xFF00).collect();
    let mut routes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for feature in endpoints.iter().filter(|e| e.feature_length == 17 && e.has_feature08) {
        let feature_container = container(feature.container_id.as_deref());
        for input in endpoints.iter().filter(|e| e.input_length == 17 && e.has_input09) {
            if feature.product_id != input.product_id {
                continue;
            }
            let same_path = feature.path.to_lowercase() == input.path.to_lowercase();
            if !same_path && (feature_container.is_none() || feature_container != container(input.container_id.as_deref())) {
                continue;
            }
            if !seen.insert(format!("{}\n{}", feature.path, input.path).to_lowercase()) {
                continue;
            }
            let base = feature_container.clone().unwrap_or_else(|| feature.path.to_lowercase());
            routes.push(XenicsRoute {
                feature: (*feature).clone(),
                input: (*input).clone(),
                device_id: format!("xenics:{}:{:04x}", base, feature.product_id),
            });
        }
    }
    routes
}

pub fn device_name(feature_product: Option<&str>, input_product: Option<&str>) -> String {
    for product in [feature_product, input_product].into_iter().flatten() {
        if product.trim().is_empty() {
            continue;
        }
        let mut clean = String::new();
        let mut count = 0;
        for c in product.chars() {
            if c == '\0' {
                break;
            }
            clean.push(if is_control(c) || c == '\u{2028}' || c == '\u{2029}' { ' ' } else { c });
            count += c.len_utf16();
            if count >= 128 {
                break;
            }
        }
        let trimmed = clean.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "Xenics / OEM マウス".into()
}

#[cfg(windows)]
pub use reader::XenicsBatteryReader;

#[cfg(not(windows))]
pub struct XenicsBatteryReader;

#[cfg(not(windows))]
impl XenicsBatteryReader {
    pub fn new() -> Self {
        XenicsBatteryReader
    }
    pub fn scan(&self) -> BatteryScan {
        BatteryScan::diagnostic("Xenics: Windows only")
    }
}

#[cfg(windows)]
mod reader {
    use super::*;
    use crate::model::BatteryReading;
    use crate::native::*;
    use crate::worker::{catch, Outcome, SingleFlight};
    use chrono::Local;
    use std::fmt::Write;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    static RETIRED: RetiredIo = RetiredIo::new();
    static FLIGHT: SingleFlight<BatteryScan> = SingleFlight::new();

    pub struct XenicsBatteryReader;

    impl Default for XenicsBatteryReader {
        fn default() -> Self {
            Self::new()
        }
    }

    impl XenicsBatteryReader {
        pub fn new() -> Self {
            XenicsBatteryReader
        }

        pub fn scan(&self) -> BatteryScan {
            let budget = Duration::from_millis(SCAN_BUDGET_MS);
            match FLIGHT
                .run(budget, move || catch(|| scan_core(budget)).unwrap_or_else(|e| BatteryScan::diagnostic(format!("Xenics: {e}"))))
            {
                Outcome::Done(scan) => scan,
                Outcome::Busy => BatteryScan::diagnostic("Xenics: previous HID query is still pending."),
                Outcome::TimedOut => BatteryScan::diagnostic("Xenics: HID query timed out; retry after it finishes."),
            }
        }
    }

    fn scan_core(budget: Duration) -> BatteryScan {
        let mut scan = BatteryScan::default();
        let mut log = String::from("Xenics / OEM battery (experimental; command 04 only):\r\n");
        let clock = Instant::now();
        let mutex = NamedMutex::acquire("Local\\MouseBatteryIndicator.XenicsBatteryProbe", Duration::ZERO);
        if !mutex.owned() {
            scan.diagnostic = log + "Another battery query is in progress.";
            return scan;
        }
        if !RETIRED.reap() {
            scan.diagnostic = log + "Previous HID cancellation is still pending.";
            return scan;
        }
        let endpoints = enumerate(&mut log, clock, budget);
        let routes = create_routes(&endpoints);
        // Group by device ID, keeping first-seen order.
        let mut groups: Vec<(String, Vec<&XenicsRoute>)> = Vec::new();
        for route in &routes {
            match groups.iter_mut().find(|(id, _)| id.eq_ignore_ascii_case(&route.device_id)) {
                Some((_, list)) => list.push(route),
                None => groups.push((route.device_id.clone(), vec![route])),
            }
        }
        for (_, group) in &groups {
            if clock.elapsed() >= budget {
                log.push_str("Scan time limit reached.\r\n");
                break;
            }
            let first = group[0];
            let mut reading = BatteryReading {
                device_id: Some(first.device_id.clone()),
                provider: "Xenics".into(),
                container_id: container(first.feature.container_id.as_deref()),
                device_name: device_name(Some(&first.feature.product), Some(&first.input.product)),
                connection: if first.feature.product_id == 0xFA7C { "USB レシーバー" } else { "USB" }.into(),
                detail: "残量を取得できません。".into(),
                ..Default::default()
            };
            let mut error = "対応する入力レポートがありません。".to_string();
            for route in group.iter().take(4) {
                let remaining = budget.saturating_sub(clock.elapsed()).min(Duration::from_millis(900));
                if remaining.is_zero() || !RETIRED.reap() {
                    break;
                }
                match Transport::open(route) {
                    Err(e) => error = e,
                    Ok(transport) => match transport.read_battery(remaining) {
                        Err(e) => error = e,
                        Ok(reply) => match parse_response(Some(&reply)) {
                            Err(e) => error = e,
                            Ok((percentage, charging)) => {
                                reading.connected = true;
                                reading.percentage = Some(percentage);
                                reading.is_charging = Some(charging);
                                reading.timestamp = Local::now();
                                reading.detail = String::new();
                                break;
                            }
                        },
                    },
                }
            }
            if !reading.connected {
                reading.detail = error.clone();
            }
            let _ = write!(
                log,
                "25A7:{:04X} {}: {}\r\n",
                first.feature.product_id,
                reading.device_name,
                match reading.percentage {
                    Some(p) => format!("{p}%{}", if reading.is_charging == Some(true) { " charging" } else { "" }),
                    None => error,
                }
            );
            scan.readings.push(reading);
        }
        if routes.is_empty() {
            log.push_str(
                "No supported vendor report 08/09 route. Exact GE AIR model identification is not inferred from shared USB IDs.\r\n",
            );
        }
        if scan.readings.iter().any(|r| !r.connected) {
            log.push_str("Check that the mouse is awake. Firmware may require the manufacturer's initialization; no authentication or pairing command was attempted.\r\n");
        }
        scan.diagnostic = log;
        scan
    }

    struct Transport {
        feature: Arc<OwnedHandle>,
        input: Arc<OwnedHandle>,
    }

    impl Transport {
        fn open(route: &XenicsRoute) -> Result<Transport, String> {
            if !RETIRED.reap() {
                return Err("HID cancellation is pending.".into());
            }
            let input = open_device(&route.input.path, GENERIC_READ_ONLY, true);
            if !input.is_valid() {
                return Err(format!("HID を開けません (Windows {}).", last_error()));
            }
            let feature = open_device(&route.feature.path, GENERIC_READ_WRITE, true);
            if !feature.is_valid() {
                return Err(format!("HID を開けません (Windows {}).", last_error()));
            }
            Ok(Transport { feature: Arc::new(feature), input: Arc::new(input) })
        }

        fn read_battery(&self, timeout: Duration) -> Result<Vec<u8>, String> {
            let clock = Instant::now();
            let remaining = || timeout.saturating_sub(clock.elapsed());
            // Arm the dedicated vendor input first so a fast response cannot
            // be lost between a feature send and opening the receive handle.
            let mut receive = arm_fresh_read(&self.input, clock, timeout)?;
            let mut send = PendingIo::new(&self.feature, 17, Some(&battery_request())).ok_or("HID I/O (event).")?;
            let sent = send.begin(IoKind::Ioctl(SET_FEATURE_IOCTL)).and_then(|_| wait(&mut send, remaining()));
            RETIRED.retire(send, Duration::from_millis(40));
            if let Err(e) = sent {
                RETIRED.retire(receive, Duration::from_millis(40));
                return Err(e);
            }
            let mut packets = 0;
            while packets < 32 && clock.elapsed() < timeout {
                packets += 1;
                if let Err(e) = wait(&mut receive, remaining()) {
                    RETIRED.retire(receive, Duration::from_millis(40));
                    return Err(e);
                }
                let response = if receive.transferred() == 17 { Some(receive.data().to_vec()) } else { None };
                if is_battery_response(response.as_deref()) {
                    return Ok(response.unwrap());
                }
                receive = PendingIo::new(&self.input, 17, None).ok_or("HID I/O (event).")?;
                if let Err(e) = receive.begin(IoKind::Read) {
                    return Err(format!("{e}."));
                }
            }
            RETIRED.retire(receive, Duration::from_millis(40));
            Err("残量の応答がありません。".into())
        }
    }

    fn wait(io: &mut PendingIo, timeout: Duration) -> Result<(), String> {
        match io.wait(timeout) {
            Ok(()) => Ok(()),
            Err(WaitError::TimedOut) => Err("残量の応答が時間内に届きませんでした。".into()),
            Err(WaitError::Failed(code)) => Err(format!("HID I/O (Windows {code}).")),
        }
    }

    /// This protocol has no transaction counter. Drop packets already
    /// queued before our query instead of presenting them as a new read.
    fn arm_fresh_read(handle: &Arc<OwnedHandle>, clock: Instant, timeout: Duration) -> Result<PendingIo, String> {
        for _ in 0..32 {
            if clock.elapsed() >= timeout {
                break;
            }
            let mut read = PendingIo::new(handle, 17, None).ok_or("HID I/O (event).")?;
            if let Err(e) = read.begin(IoKind::Read) {
                RETIRED.retire(read, Duration::from_millis(40));
                return Err(format!("{e}."));
            }
            if !read.is_complete() {
                return Ok(read);
            }
        }
        Err("照会前の入力が続いているため、残量を確認できません。".into())
    }

    fn enumerate(log: &mut String, clock: Instant, budget: Duration) -> Vec<XenicsEndpoint> {
        let mut endpoints = Vec::new();
        let outcome = for_each_hid_interface(clock, Some(budget), |step| {
            let EnumStep::Interface(interface) = step else { return true };
            if !interface.path.to_lowercase().contains("vid_25a7") {
                return true;
            }
            let handle = open_device(&interface.path, 0, false);
            if !handle.is_valid() {
                return true;
            }
            let Some(attributes) = attributes(&handle) else { return true };
            if !supported(attributes.vendor_id, attributes.product_id) {
                return true;
            }
            let Some(preparsed) = Preparsed::get(&handle) else { return true };
            let Some(caps) = preparsed.caps() else { return true };
            let _ = write!(
                log,
                "25A7:{:04X} usage {:04X}/{:04X} input {} feature {}\r\n",
                attributes.product_id, caps.usage_page, caps.usage, caps.input_length, caps.feature_length
            );
            if caps.usage_page < 0xFF00 {
                return true;
            }
            let receive = caps.input_length == 17 && preparsed.has_report(0, caps.input_value_caps, caps.input_button_caps, 9);
            let send = caps.feature_length == 17 && preparsed.has_report(2, caps.feature_value_caps, caps.feature_button_caps, 8);
            if !receive && !send {
                return true;
            }
            endpoints.push(XenicsEndpoint {
                path: interface.path,
                vendor_id: attributes.vendor_id,
                product_id: attributes.product_id,
                usage_page: caps.usage_page,
                input_length: caps.input_length,
                feature_length: caps.feature_length,
                has_input09: receive,
                has_feature08: send,
                container_id: container(interface.container_id.as_deref()),
                product: product_string(&handle, 126),
            });
            true
        });
        if let Err(code) = outcome {
            let _ = write!(log, "Scan failed (Windows {code}).\r\n");
        }
        endpoints
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(percentage: u8, charging: u8) -> Vec<u8> {
        let mut p = vec![0u8; 17];
        p[0] = 9;
        p[1] = 4;
        p[6] = percentage;
        p[7] = charging;
        p
    }

    #[test]
    fn request_and_response() {
        let request = battery_request();
        assert_eq!((request.len(), request[0], request[1], request[16]), (17, 8, 4, 0x49));
        assert!(request[2..16].iter().all(|&b| b == 0));
        assert_eq!(request.iter().map(|&b| b as u32).sum::<u32>() & 255, 0x55);
        assert_eq!(SET_FEATURE_IOCTL, (11 << 16) | (100 << 2) | 1);
        for pct in 0..=100u8 {
            let mut r = reply(pct, 0);
            assert_eq!(parse_response(Some(&r)), Ok((pct as i32, false)));
            r[7] = 1;
            assert_eq!(parse_response(Some(&r)), Ok((pct as i32, true)));
        }
        assert_eq!(parse_response(Some(&reply(67, 255))), Ok((67, true)));
        for pct in 101..=255u8 {
            assert!(parse_response(Some(&reply(pct, 0))).is_err());
        }
        assert!(parse_response(None).is_err());
        for size in 0..=32usize {
            if size == 17 {
                continue;
            }
            let mut r = vec![0u8; size];
            let source = reply(40, 0);
            let n = size.min(17);
            r[..n].copy_from_slice(&source[..n]);
            assert!(parse_response(Some(&r)).is_err());
        }
        let mut p = reply(40, 1);
        p[0] = 8;
        assert!(parse_response(Some(&p)).is_err());
        let mut p = reply(40, 1);
        p[1] = 0x0A;
        assert!(parse_response(Some(&p)).is_err());
        let mut p = reply(40, 1);
        p[2] = 1;
        assert!(parse_response(Some(&p)).is_err());
        let mut p = reply(40, 1);
        p[16] = 0xAE;
        assert!(parse_response(Some(&p)).is_ok());
    }

    fn endpoint(path: &str, container: Option<&str>, send: bool, receive: bool) -> XenicsEndpoint {
        XenicsEndpoint {
            path: path.into(),
            container_id: container.map(String::from),
            vendor_id: 0x25A7,
            product_id: 0xFA7C,
            usage_page: 0xFF00,
            input_length: if receive { 17 } else { 0 },
            feature_length: if send { 17 } else { 0 },
            has_feature08: send,
            has_input09: receive,
            product: String::new(),
        }
    }

    #[test]
    fn routes() {
        let a = "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE";
        let b = "BBBBBBBB-BBBB-CCCC-DDDD-EEEEEEEEEEEE";
        let output_a = endpoint("output-a", Some(a), true, false);
        let a_braced = format!("{{{}}}", a.to_lowercase());
        let mut input_a = endpoint("input-a", Some(&a_braced), false, true);
        let output_b = endpoint("output-b", Some(b), true, false);
        let input_b = endpoint("input-b", Some(b), false, true);
        let routes = create_routes(&[output_a.clone(), input_a.clone(), output_b.clone(), input_b.clone()]);
        assert_eq!(routes.len(), 2);
        assert!(routes.iter().all(|r| r.feature.path[7..] == r.input.path[6..]));
        assert_ne!(routes[0].device_id, routes[1].device_id);
        assert!(create_routes(&[output_a.clone(), input_b.clone()]).is_empty());
        input_a.product_id = 0xFA7B;
        assert!(create_routes(&[output_a.clone(), input_a.clone()]).is_empty());
        input_a.product_id = 0xFA7C;
        let mut output_none = output_a.clone();
        output_none.container_id = None;
        input_a.container_id = None;
        assert!(create_routes(&[output_none.clone(), input_a.clone()]).is_empty());
        output_none.container_id = Some("00000000-0000-0000-0000-000000000000".into());
        input_a.container_id = output_none.container_id.clone();
        assert!(create_routes(&[output_none, input_a]).is_empty());
        let mut combined = endpoint("combined", None, true, true);
        assert_eq!(create_routes(&[combined.clone()]).len(), 1);
        assert_eq!(create_routes(&[combined.clone(), combined.clone()]).len(), 1);
        combined.usage_page = 1;
        assert!(create_routes(&[combined.clone()]).is_empty());
        combined.usage_page = 0xFF00;
        combined.has_input09 = false;
        assert!(create_routes(&[combined.clone()]).is_empty());
        combined.has_input09 = true;
        combined.has_feature08 = false;
        assert!(create_routes(&[combined.clone()]).is_empty());
        combined.has_feature08 = true;
        combined.feature_length = 65;
        assert!(create_routes(&[combined.clone()]).is_empty());
        combined.feature_length = 17;
        combined.vendor_id = 0x046D;
        assert!(create_routes(&[combined]).is_empty());
        assert!(supported(0x25A7, 0xFA7B) && supported(0x25A7, 0xFA7C));
        assert!(!supported(0x33E4, 0x00AA) && !supported(0x3299, 0x4EB7) && !supported(0x25A7, 0xFA7D));
    }

    #[test]
    fn names() {
        assert_eq!(device_name(Some("TITAN GE AIR"), Some("receiver")), "TITAN GE AIR");
        assert_eq!(device_name(Some("Redragon M914"), None), "Redragon M914");
        assert_eq!(device_name(None, Some("Receiver")), "Receiver");
        assert!(!device_name(None, None).contains("GE AIR"));
        assert_eq!(device_name(Some("Mouse\r\nInjected\u{2028}text\0secret"), None), "Mouse  Injected text");
        assert_eq!(device_name(Some(&"x".repeat(200)), None).len(), 128);
    }
}
