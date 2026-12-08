//! Logitech HID++ 2.0 battery reader.
//!
//! Protocol facts, independently implemented:
//! https://github.com/Logitech/cpg-docs/tree/master/hidpp20
//! https://github.com/torvalds/linux/blob/master/drivers/hid/hid-logitech-hidpp.c
//! https://github.com/pwr-Solaar/Solaar/blob/master/lib/logitech_receiver/hidpp20.py

use crate::model::{is_control, BatteryReading, BatteryScan};
use std::fmt::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub const SCAN_BUDGET: Duration = Duration::from_millis(7000);

pub fn request(device: u8, feature: u8, function: u8, software: u8, parameters: &[u8]) -> Result<[u8; 20], &'static str> {
    if (device != 0xFF && !(1..=6).contains(&device)) || function > 15 || software == 0 || software > 15 || parameters.len() > 16 {
        return Err("HID++ の問い合わせが不正です。");
    }
    let mut request = [0u8; 20];
    request[0] = 0x11;
    request[1] = device;
    request[2] = feature;
    request[3] = (function << 4) | software;
    request[4..4 + parameters.len()].copy_from_slice(parameters);
    Ok(request)
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Match {
    /// The exact reply to the request.
    Reply,
    /// The exact error reply to the request.
    Error,
    /// Another client's packet, an event, or a malformed packet.
    Other,
}

pub fn match_response(request: &[u8], response: Option<&[u8]>) -> Match {
    let Some(response) = response else { return Match::Other };
    if request.len() < 7
        || response.len() < 7
        || (response[0] != 0x10 && response[0] != 0x11)
        || (response[0] == 0x11 && response.len() < 20)
        || response[1] != request[1]
    {
        return Match::Other;
    }
    if (response[2] == 0x8F && response[0] == 0x10) || (response[2] == 0xFF && response[0] == 0x11) {
        return if response[3] == request[2] && response[4] == request[3] { Match::Error } else { Match::Other };
    }
    if response[2] == request[2] && response[3] == request[3] {
        Match::Reply
    } else {
        Match::Other
    }
}

pub fn is_mouse(kind: u8) -> bool {
    kind == 3 || kind == 5
}

pub fn parameters(report: &[u8]) -> Option<Vec<u8>> {
    if report.len() < 7 {
        return None;
    }
    let length = if report[0] == 0x10 {
        3
    } else if report[0] == 0x11 && report.len() >= 20 {
        16
    } else {
        return None;
    };
    Some(report[4..4 + length].to_vec())
}

/// The battery part of a reading, before it is attached to a device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BatteryValue {
    pub percentage: Option<i32>,
    pub is_charging: Option<bool>,
    pub battery_level_text: Option<String>,
    pub is_approximate: bool,
    pub detail: String,
}

pub fn parse_unified(capabilities: Option<&[u8]>, data: Option<&[u8]>) -> Option<BatteryValue> {
    let capabilities = capabilities?;
    let data = data?;
    if capabilities.len() < 2 || data.len() < 4 || data[2] > 4 {
        return None;
    }
    let percentage = capabilities[1] & 2 != 0;
    if percentage && data[0] > 100 {
        return None;
    }
    Some(BatteryValue {
        percentage: if percentage { Some(data[0] as i32) } else { None },
        is_charging: if data[2] == 4 { None } else { Some(data[2] == 1 || data[2] == 2) },
        is_approximate: false,
        battery_level_text: if percentage { None } else { Some(unified_level(data[1] & capabilities[0]).into()) },
        detail: if data[2] == 4 {
            "マウスが充電エラーを報告しています。"
        } else if percentage {
            ""
        } else {
            "このマウスは残量を段階で通知します。"
        }
        .into(),
    })
}

fn unified_level(value: u8) -> &'static str {
    if value & 8 != 0 {
        "満充電"
    } else if value & 4 != 0 {
        "残量良好"
    } else if value & 2 != 0 {
        "残量少"
    } else if value & 1 != 0 {
        "残量わずか"
    } else {
        "残量不明"
    }
}

pub fn parse_level_status(capabilities: Option<&[u8]>, data: Option<&[u8]>) -> Option<BatteryValue> {
    let capabilities = capabilities?;
    let data = data?;
    if capabilities.len() < 2 || data.len() < 3 || data[0] > 100 || data[1] > 100 || data[2] > 7 {
        return None;
    }
    let percentage = capabilities[0] >= 10 && capabilities[1] & 2 != 0;
    let mut value = BatteryValue {
        percentage: if percentage && data[0] > 0 { Some(data[0] as i32) } else { None },
        is_charging: if data[2] > 4 { None } else { Some(matches!(data[2], 1 | 2 | 4)) },
        ..Default::default()
    };
    if value.percentage.is_none() {
        value.battery_level_text = Some(
            if data[2] == 3 {
                "満充電"
            } else if data[0] == 0 {
                "残量不明"
            } else if data[0] < 11 {
                "残量わずか"
            } else if data[0] < 30 {
                "残量少"
            } else if data[0] < 81 {
                "残量良好"
            } else {
                "満充電"
            }
            .into(),
        );
    }
    value.detail = if data[2] > 4 {
        "マウスが電池または充電のエラーを報告しています。"
    } else if !percentage {
        "このマウスは残量を段階で通知します。"
    } else if data[0] == 0 {
        "マウスが残量の数値を通知していません。"
    } else {
        ""
    }
    .into();
    Some(value)
}

pub fn parse_voltage(data: Option<&[u8]>, adc: bool) -> Option<BatteryValue> {
    let data = data?;
    if data.len() < 3 {
        return None;
    }
    let millivolts = ((data[0] as i32) << 8) | data[1] as i32;
    if !(500..=5000).contains(&millivolts) {
        return None;
    }
    let flags = data[2];
    if adc {
        if flags != 1 && flags != 3 && flags != 7 {
            return None;
        }
        // 1F20 covers different battery chemistries. Do not apply a
        // headset curve or the 1001 curve to arbitrary mice.
        return Some(BatteryValue {
            is_charging: Some(flags == 3),
            percentage: None,
            is_approximate: false,
            battery_level_text: Some(if flags == 7 { "満充電" } else { "電圧のみ" }.into()),
            detail: format!("電池電圧 {millivolts} mV（残量の数値は取得できません）。"),
        });
    }
    let charge = flags & 7;
    let is_charging = if flags & 0x80 == 0 {
        Some(false)
    } else if charge == 0 {
        Some(true)
    } else if charge == 1 {
        Some(false)
    } else {
        None
    };
    // Publicly observed 1001 Li-ion curve; outside its range we only
    // show voltage. The taskbar and popup must label this as estimated.
    let percentage = estimate_percentage(millivolts);
    Some(BatteryValue {
        is_charging,
        percentage,
        is_approximate: percentage.is_some(),
        battery_level_text: if percentage.is_some() { None } else { Some("電圧のみ".into()) },
        detail: format!(
            "電池電圧 {millivolts} mV{}{}",
            if percentage.is_some() { " からの推定値です。" } else { "（残量の数値は取得できません）。" },
            if flags & 0x80 != 0 && charge >= 2 { "充電状態は不明です。" } else { "" }
        ),
    })
}

pub fn estimate_percentage(millivolts: i32) -> Option<i32> {
    if !(3500..=4400).contains(&millivolts) {
        return None;
    }
    // Measurement points, not a claim of model-specific calibration.
    const VOLTAGE: [i32; 13] = [3500, 3579, 3646, 3671, 3717, 3751, 3778, 3811, 3859, 3922, 3989, 4067, 4186];
    const PERCENT: [i32; 13] = [0, 2, 5, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100];
    for i in 1..VOLTAGE.len() {
        if millivolts > VOLTAGE[i] {
            continue;
        }
        let step = (millivolts - VOLTAGE[i - 1]) as f64 * (PERCENT[i] - PERCENT[i - 1]) as f64 / (VOLTAGE[i] - VOLTAGE[i - 1]) as f64;
        return Some(PERCENT[i - 1] + round_half_even(step) as i32);
    }
    Some(100)
}

/// `Math.Round` uses banker's rounding.
fn round_half_even(value: f64) -> f64 {
    let rounded = value.round();
    if (value - value.trunc()).abs() == 0.5 && rounded % 2.0 != 0.0 {
        rounded - value.signum()
    } else {
        rounded
    }
}

pub struct LogitechEndpoint {
    pub path: String,
    pub container_id: Option<String>,
    #[allow(dead_code)] // Kept for diagnostics and parity with the endpoint record.
    pub product_id: u16,
    pub input_length: usize,
    pub output_length: usize,
}

pub trait LogitechTransport {
    /// Sends a long GET report and returns the matching reply, skipping unrelated packets.
    fn exchange(&mut self, request: &[u8; 20], timeout: Duration) -> Result<Vec<u8>, String>;
}

static SEQUENCE: AtomicU32 = AtomicU32::new(0);

fn next_software_id() -> u8 {
    if SEQUENCE.load(Ordering::Relaxed) == 0 {
        let seed = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(1) as u32) & 0x7FFF;
        let _ = SEQUENCE.compare_exchange(0, seed.max(1), Ordering::Relaxed, Ordering::Relaxed);
    }
    ((SEQUENCE.fetch_add(1, Ordering::Relaxed).wrapping_add(1) & 0x7FFF_FFFF) % 15 + 1) as u8
}

struct QuerySession<'a> {
    transport: &'a mut dyn LogitechTransport,
    device: u8,
    clock: Instant,
    log: &'a mut String,
}

impl QuerySession<'_> {
    fn find(&mut self, feature: u16) -> u8 {
        match self.get(0, 0, 0, &[(feature >> 8) as u8, feature as u8]) {
            Some(reply) if reply.len() >= 3 && reply[0] != 0xFF => reply[0],
            _ => 0,
        }
    }

    fn get(&mut self, feature_id: u16, feature_index: u8, function: u8, params: &[u8]) -> Option<Vec<u8>> {
        // Allowlist every command dispatched to the device. Merely using
        // WriteFile is required for GET request transport, never for settings.
        let allowed = (feature_id == 0 && feature_index == 0 && (function == 0 || function == 1))
            || (feature_id == 0x0005 && function <= 2)
            || ((feature_id == 0x1004 || feature_id == 0x1000) && function <= 1)
            || ((feature_id == 0x1001 || feature_id == 0x1F20) && function == 0);
        assert!(allowed, "読み取り専用コマンドではありません。");
        let elapsed = self.clock.elapsed();
        if elapsed >= SCAN_BUDGET {
            return None;
        }
        let remaining = SCAN_BUDGET - elapsed;
        let request = request(self.device, feature_index, function, next_software_id(), params).ok()?;
        let result = self.transport.exchange(&request, remaining.min(Duration::from_millis(350)));
        match result {
            Ok(response) if match_response(&request, Some(&response)) == Match::Reply => parameters(&response),
            other => {
                let error = match other {
                    Err(e) => e,
                    Ok(_) => "応答が一致しません。".into(),
                };
                let _ = write!(self.log, "slot {:02X}, feature {:04X}/{}: {}\r\n", self.device, feature_id, function, error);
                None
            }
        }
    }
}

pub fn read_device(
    transport: &mut dyn LogitechTransport,
    endpoint: &LogitechEndpoint,
    device: u8,
    clock: Instant,
    log: &mut String,
) -> Option<BatteryReading> {
    let mut session = QuerySession { transport, device, clock, log };
    let challenge = next_software_id() + 0x60;
    let ping = session.get(0x0000, 0, 1, &[0, 0, challenge])?;
    if ping.len() < 3 || ping[0] < 2 || ping[2] != challenge {
        return None;
    }
    let name_feature = session.find(0x0005);
    if name_feature == 0 {
        return None;
    }
    let kind = session.get(0x0005, name_feature, 2, &[])?;
    if kind.is_empty() || !is_mouse(kind[0]) {
        return None;
    }
    let name = read_name(&mut session, name_feature);
    let mut reading = BatteryReading {
        device_id: Some(format!("logitech:{}:{:02X}", endpoint.path.to_lowercase(), device)),
        provider: "Logitech".into(),
        connected: true,
        // A receiver's container belongs to all its paired slots, so it
        // cannot identify an individual mouse for cross-provider merging.
        container_id: if device == 0xFF { endpoint.container_id.clone() } else { None },
        device_name: name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Logitech マウス".into()),
        connection: if device == 0xFF { "USB" } else { "USB レシーバー" }.into(),
        detail: "このマウスの残量は取得できません。".into(),
        ..Default::default()
    };
    let mut fallback: Option<BatteryValue> = None;
    for feature_id in [0x1004u16, 0x1000, 0x1001, 0x1F20] {
        let feature = session.find(feature_id);
        if feature == 0 {
            continue;
        }
        let (capability, data) = if feature_id == 0x1004 {
            let capability = session.get(feature_id, feature, 0, &[]);
            (capability, session.get(feature_id, feature, 1, &[]))
        } else {
            let capability = if feature_id == 0x1000 { session.get(feature_id, feature, 1, &[]) } else { None };
            (capability, session.get(feature_id, feature, 0, &[]))
        };
        let value = match feature_id {
            0x1004 => parse_unified(capability.as_deref(), data.as_deref()),
            0x1000 => parse_level_status(capability.as_deref(), data.as_deref()),
            _ => parse_voltage(data.as_deref(), feature_id == 0x1F20),
        };
        let Some(value) = value else { continue };
        let _ = write!(session.log, "slot {:02X} battery feature {:04X} OK\r\n", device, feature_id);
        let exact = value.percentage.is_some() && !value.is_approximate;
        if fallback.as_ref().is_none_or(|f| f.percentage.is_none() && value.percentage.is_some()) {
            fallback = Some(value);
        }
        if exact {
            break;
        }
    }
    if let Some(value) = fallback {
        reading.percentage = value.percentage;
        reading.is_charging = value.is_charging;
        reading.battery_level_text = value.battery_level_text;
        reading.is_approximate = value.is_approximate;
        reading.detail = value.detail;
    }
    Some(reading)
}

fn read_name(session: &mut QuerySession, feature: u8) -> Option<String> {
    let length_reply = session.get(0x0005, feature, 0, &[])?;
    let length = *length_reply.first()? as usize;
    if length == 0 || length > 96 {
        return None;
    }
    let mut name = vec![0u8; length];
    let mut position = 0;
    while position < length {
        let part = session.get(0x0005, feature, 1, &[position as u8])?;
        if part.is_empty() {
            return None;
        }
        let copy = part.len().min(length - position);
        name[position..position + copy].copy_from_slice(&part[..copy]);
        position += copy;
    }
    let text = String::from_utf8(name).ok()?;
    let text = text.trim_end_matches('\0').trim().to_string();
    if text.chars().any(is_control) {
        return None;
    }
    Some(text)
}

pub fn scan_diagnostic_busy() -> BatteryScan {
    BatteryScan::diagnostic("Logitech: 前回の問い合わせの終了を待っています。")
}

#[cfg(windows)]
pub use reader::LogitechBatteryReader;

#[cfg(not(windows))]
pub struct LogitechBatteryReader;

#[cfg(not(windows))]
impl LogitechBatteryReader {
    pub fn new() -> Self {
        LogitechBatteryReader
    }
    pub fn scan(&self) -> BatteryScan {
        BatteryScan::diagnostic("Logitech: Windows only")
    }
}

#[cfg(windows)]
mod reader {
    use super::*;
    use crate::native::*;
    use crate::worker::{Outcome, SingleFlight};
    use std::collections::HashSet;
    use std::sync::Arc;

    static RETIRED: RetiredIo = RetiredIo::new();

    /// Only a vendor command collection is opened. Windows' mouse and keyboard
    /// input collections are never opened for read/write or consumed here.
    pub struct LogitechHidTransport {
        handle: Arc<OwnedHandle>,
        input_length: usize,
        output_length: usize,
        faulted: bool,
    }

    impl LogitechHidTransport {
        pub fn open(endpoint: &LogitechEndpoint) -> Result<Self, String> {
            if !RETIRED.reap() {
                return Err("HID のキャンセル完了を待っています。".into());
            }
            let handle = open_device(&endpoint.path, GENERIC_READ_WRITE, true);
            if !handle.is_valid() {
                return Err(win32_error("HID を開けません", last_error()));
            }
            Ok(LogitechHidTransport {
                handle: Arc::new(handle),
                input_length: endpoint.input_length,
                output_length: endpoint.output_length,
                faulted: false,
            })
        }

        fn transfer(&self, data: &[u8], length: usize, write: bool, timeout: Duration) -> Result<Vec<u8>, String> {
            let mut io =
                PendingIo::new(&self.handle, length, if write { Some(data) } else { None }).ok_or_else(|| "HID I/O (event)".to_string())?;
            io.begin(if write { IoKind::Write } else { IoKind::Read })?;
            match io.wait(timeout) {
                Ok(()) => {
                    if io.transferred() as usize > length {
                        return Err("HID の応答長が不正です。".into());
                    }
                    Ok(io.data().to_vec())
                }
                Err(WaitError::Failed(code)) => Err(format!("HID I/O (Windows {code})")),
                Err(WaitError::TimedOut) => {
                    // A broken driver must neither retain a pointer to freed memory
                    // nor cause unlimited background workers / cancellation buffers.
                    RETIRED.retire(io, Duration::from_millis(100));
                    Err("HID の応答が時間内に届きませんでした。".into())
                }
            }
        }
    }

    fn remaining(clock: Instant, timeout: Duration) -> Duration {
        timeout.saturating_sub(clock.elapsed()).max(Duration::from_millis(1))
    }

    impl LogitechTransport for LogitechHidTransport {
        fn exchange(&mut self, request: &[u8; 20], timeout: Duration) -> Result<Vec<u8>, String> {
            if self.faulted || timeout.is_zero() {
                return Err("HID の応答待ちが終了しました。".into());
            }
            assert!(request[0] == 0x11, "HID++ の long GET report が必要です。");
            let clock = Instant::now();
            let mut outgoing = vec![0u8; self.output_length];
            outgoing[..20].copy_from_slice(request);
            match self.transfer(&outgoing, self.output_length, true, remaining(clock, timeout)) {
                Ok(written) if written.len() == self.output_length => {}
                Ok(_) => {
                    self.faulted = true;
                    return Err("HID の送信長が一致しません。".into());
                }
                Err(e) => {
                    self.faulted = true;
                    return Err(e);
                }
            }
            // A bounded number of unrelated HID++ notifications can arrive while
            // G HUB / Options+ is also using its own shared command handle.
            let mut packet = 0;
            while packet < 128 && clock.elapsed() < timeout {
                packet += 1;
                let incoming = match self.transfer(&[], self.input_length, false, remaining(clock, timeout)) {
                    Ok(data) => data,
                    Err(e) => {
                        self.faulted = true;
                        return Err(e);
                    }
                };
                if incoming.len() < 7 {
                    continue;
                }
                match match_response(request, Some(&incoming)) {
                    Match::Reply => return Ok(incoming),
                    Match::Error => return Err(format!("HID++ error 0x{:02X}", incoming[5])),
                    Match::Other => {}
                }
            }
            self.faulted = true;
            Err("HID++ の応答がありません。".into())
        }
    }

    pub struct LogitechBatteryReader {
        flight: SingleFlight<BatteryScan>,
        operation: Arc<dyn Fn() -> BatteryScan + Send + Sync>,
    }

    impl Default for LogitechBatteryReader {
        fn default() -> Self {
            Self::new()
        }
    }

    impl LogitechBatteryReader {
        pub fn new() -> Self {
            Self::with_operation(Arc::new(scan_core))
        }

        pub fn with_operation(operation: Arc<dyn Fn() -> BatteryScan + Send + Sync>) -> Self {
            LogitechBatteryReader { flight: SingleFlight::new(), operation }
        }

        pub fn scan(&self) -> BatteryScan {
            // Only the call starting an operation can return its result.
            // Reusing a prior timed-out operation would present old data as a
            // fresh reading, even if that operation finishes during this call.
            let operation = self.operation.clone();
            match self.flight.run(Duration::from_millis(8000), move || operation()) {
                Outcome::Done(scan) => scan,
                Outcome::Busy => scan_diagnostic_busy(),
                Outcome::TimedOut => BatteryScan::diagnostic("Logitech: デバイスの応答待ちが時間内に完了しませんでした。"),
            }
        }
    }

    fn scan_core() -> BatteryScan {
        let mut result = BatteryScan::default();
        let clock = Instant::now();
        let mut log = String::new();
        {
            let mutex = NamedMutex::acquire("Local\\MouseBatteryIndicator.LogitechQuery", Duration::from_millis(250));
            if !mutex.owned() {
                log.push_str("別の Logitech 問い合わせが実行中です。\r\n");
            } else if !RETIRED.reap() {
                log.push_str("HID のキャンセル完了を待っています。\r\n");
            } else {
                scan_endpoints(&mut result, &mut log, clock);
            }
        }
        let _ = write!(log, "Logitech: {} device(s), {} ms\r\n", result.readings.len(), clock.elapsed().as_millis());
        result.diagnostic = log;
        result
    }

    fn scan_endpoints(result: &mut BatteryScan, log: &mut String, clock: Instant) {
        let endpoints = enumerate(log, clock);
        let mut seen: HashSet<String> = HashSet::new();
        'endpoints: for endpoint in &endpoints {
            if clock.elapsed() >= SCAN_BUDGET {
                break;
            }
            for index in [0xFFu8, 1, 2, 3, 4, 5, 6] {
                if clock.elapsed() >= SCAN_BUDGET {
                    break 'endpoints;
                }
                let base = endpoint.container_id.as_deref().filter(|c| !c.is_empty()).unwrap_or(&endpoint.path);
                let identity = format!("{}:{}", base, index).to_lowercase();
                if seen.contains(&identity) {
                    continue;
                }
                // A timeout discards the handle and its per-handle input
                // queue before probing the next receiver slot.
                let mut transport = match LogitechHidTransport::open(endpoint) {
                    Ok(t) => t,
                    Err(e) => {
                        let _ = write!(log, "{e}\r\n");
                        continue;
                    }
                };
                let reading = crate::worker::catch(|| read_device(&mut transport, endpoint, index, clock, log));
                match reading {
                    Ok(Some(reading)) => {
                        seen.insert(identity);
                        result.readings.push(reading);
                        // FF successfully identifying as a mouse denotes a direct
                        // device, not a receiver whose child slots need probing.
                        if index == 0xFF {
                            break;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let _ = write!(log, "{e}\r\n");
                    }
                }
            }
        }
        if endpoints.is_empty() {
            log.push_str("Logitech HID++ の command collection は見つかりませんでした。\r\n");
        }
        if clock.elapsed() >= SCAN_BUDGET {
            log.push_str("探索の制限時間に達しました。\r\n");
        }
    }

    fn enumerate(log: &mut String, clock: Instant) -> Vec<LogitechEndpoint> {
        let mut endpoints = Vec::new();
        let outcome = for_each_hid_interface(clock, Some(SCAN_BUDGET), |step| {
            let EnumStep::Interface(interface) = step else { return true };
            if !interface.path.to_lowercase().contains("vid_046d") {
                return true;
            }
            let metadata = open_device(&interface.path, 0, false);
            if !metadata.is_valid() {
                return true;
            }
            let Some(attributes) = attributes(&metadata) else { return true };
            if attributes.vendor_id != 0x046D {
                return true;
            }
            let Some(preparsed) = Preparsed::get(&metadata) else { return true };
            let Some(caps) = preparsed.caps() else { return true };
            if caps.usage_page < 0xFF00 || !(20..=512).contains(&caps.input_length) || !(20..=512).contains(&caps.output_length) {
                return true;
            }
            // Verify report 0x11 actually belongs to both directions
            // of this collection; size alone also matches audio/DFU HID.
            if !preparsed.has_report(0, caps.input_value_caps, caps.input_button_caps, 0x11)
                || !preparsed.has_report(1, caps.output_value_caps, caps.output_button_caps, 0x11)
            {
                return true;
            }
            let _ = write!(
                log,
                "Logitech PID {:04X} usage {:04X}/{:04X} HID++ long collection\r\n",
                attributes.product_id, caps.usage_page, caps.usage
            );
            endpoints.push(LogitechEndpoint {
                path: interface.path,
                container_id: interface.container_id,
                product_id: attributes.product_id,
                input_length: caps.input_length as usize,
                output_length: caps.output_length as usize,
            });
            true
        });
        if let Err(code) = outcome {
            let _ = write!(log, "{}\r\n", win32_error("HID の列挙に失敗しました", code));
        }
        endpoints
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(hex: &str) -> Vec<u8> {
        hex.split(' ').map(|p| u8::from_str_radix(p, 16).unwrap()).collect()
    }

    #[test]
    fn packets() {
        let req = request(2, 9, 1, 0xA, &[]).unwrap();
        assert_eq!(&req[..4], &[0x11, 0x02, 0x09, 0x1A]);
        let report = packet("11 02 09 1A 49 04 01 01 00 00 00 00 00 00 00 00 00 00 00 00");
        assert_eq!(match_response(&req, Some(&report)), Match::Reply);
        for (index, value) in [(1, 1u8), (2, 8), (3, 0x0A), (3, 0x1B), (3, 0x10)] {
            let mut wrong = report.clone();
            wrong[index] = value;
            assert_eq!(match_response(&req, Some(&wrong)), Match::Other);
        }
        assert_eq!(match_response(&req, Some(&packet("11 02 09 1A 49 04 01"))), Match::Other, "truncated long report");
        assert_eq!(match_response(&req, Some(&packet("10 02 09 1A 49 04 01"))), Match::Reply);
        assert_eq!(parameters(&packet("10 02 09 1A 49 04 01")).unwrap().len(), 3);
        assert_eq!(match_response(&req, Some(&packet("10 02 8F 09 1A 08 00"))), Match::Error);
        assert_eq!(match_response(&req, Some(&packet("11 02 FF 09 1A 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00"))), Match::Error);
        assert_eq!(match_response(&req, Some(&packet("11 02 FF 09 1B 08 00 00 00 00 00 00 00 00 00 00 00 00 00 00"))), Match::Other);
        assert_eq!(match_response(&req, None), Match::Other);
        assert!(request(2, 9, 1, 0, &[]).is_err(), "software ID zero is reserved for events");
    }

    #[test]
    fn unified_battery() {
        let caps = packet("0F 03");
        let p = |c: &[u8], d: &str| parse_unified(Some(c), Some(&packet(d)));
        let v = p(&caps, "49 04 01 01").unwrap();
        assert_eq!((v.percentage, v.is_charging), (Some(73), Some(true)));
        let v = p(&caps, "00 01 00 00").unwrap();
        assert_eq!((v.percentage, v.is_charging), (Some(0), Some(false)));
        let v = p(&caps, "64 08 03 01").unwrap();
        assert_eq!((v.percentage, v.is_charging), (Some(100), Some(false)));
        assert_eq!(p(&caps, "32 04 02 01").unwrap().is_charging, Some(true));
        let v = p(&caps, "32 04 04 01").unwrap();
        assert!(v.is_charging.is_none() && v.detail.contains("エラー"));
        let v = p(&packet("0F 00"), "00 04 00 00").unwrap();
        assert!(v.percentage.is_none());
        assert_eq!(v.battery_level_text.as_deref(), Some("残量良好"));
        assert_eq!(p(&packet("03 00"), "00 08 00 00").unwrap().battery_level_text.as_deref(), Some("残量不明"));
        assert_eq!(p(&packet("0F 00"), "00 03 00 00").unwrap().battery_level_text.as_deref(), Some("残量少"));
        assert_eq!(p(&packet("0F 00"), "00 0C 00 00").unwrap().battery_level_text.as_deref(), Some("満充電"));
        assert_eq!(p(&packet("07 00"), "00 0F 00 00").unwrap().battery_level_text.as_deref(), Some("残量良好"));
        assert!(p(&caps, "FF 04 00 00").is_none());
        assert!(p(&caps, "32 04 05 00").is_none());
        assert!(parse_unified(None, Some(&packet("32 04 00 00"))).is_none());
        assert!(p(&caps, "32 04 00").is_none());
    }

    #[test]
    fn level_battery() {
        let p = |c: &str, d: &str| parse_level_status(Some(&packet(c)), Some(&packet(d)));
        let v = p("64 06", "48 47 00").unwrap();
        assert_eq!((v.percentage, v.is_charging), (Some(72), Some(false)));
        let v = p("04 04", "32 14 00").unwrap();
        assert!(v.percentage.is_none());
        assert_eq!(v.battery_level_text.as_deref(), Some("残量良好"));
        let v = p("64 06", "00 00 01").unwrap();
        assert_eq!((v.percentage, v.is_charging), (None, Some(true)));
        let v = p("64 06", "00 00 03").unwrap();
        assert_eq!(v.battery_level_text.as_deref(), Some("満充電"));
        assert_eq!(v.is_charging, Some(false));
        assert_eq!(p("64 06", "20 00 04").unwrap().is_charging, Some(true));
        let v = p("64 06", "00 00 06").unwrap();
        assert!(v.is_charging.is_none() && v.detail.contains("エラー"));
        assert!(p("64 06", "65 00 00").is_none());
    }

    #[test]
    fn voltage() {
        let p = |d: &str, adc: bool| parse_voltage(Some(&packet(d)), adc);
        let v = p("0E E3 00", false).unwrap();
        assert_eq!((v.percentage, v.is_approximate, v.is_charging), (Some(50), true, Some(false)));
        assert_eq!(p("10 5A 80", false).unwrap().is_charging, Some(true));
        assert_eq!(p("10 5A 81", false).unwrap().is_charging, Some(false));
        assert_eq!(p("10 5A 82", false).unwrap().is_charging, None);
        let v = p("05 DC 00", false).unwrap();
        assert!(v.percentage.is_none() && !v.is_approximate);
        assert!(p("00 00 00", false).is_none());
        assert!(p("FF FF 00", false).is_none());
        assert!(estimate_percentage(3499).is_none() && estimate_percentage(4401).is_none());
        let v = p("0E E3 03", true).unwrap();
        assert_eq!((v.is_charging, v.percentage), (Some(true), None));
        let v = p("0E E3 07", true).unwrap();
        assert_eq!(v.is_charging, Some(false));
        assert_eq!(v.battery_level_text.as_deref(), Some("満充電"));
        assert!(p("0E E3 00", true).is_none());
        assert!(p("0E E3 0F", true).is_none());
    }

    // Synthetic protocol packets exercise the real request/parser path. They do
    // not represent a claim that a particular Logitech model was hardware-tested.
    struct Fixture {
        name: &'static str,
        kind: u8,
        offline: bool,
        wrong_ping: bool,
        battery_reads: usize,
        name_reads: usize,
    }

    impl Fixture {
        fn new() -> Self {
            Fixture {
                name: "Logitech Wireless Mouse Protocol Fixture",
                kind: 3,
                offline: false,
                wrong_ping: false,
                battery_reads: 0,
                name_reads: 0,
            }
        }
    }

    fn reply(request: &[u8; 20], params: &[u8]) -> Vec<u8> {
        let mut r = vec![0u8; 20];
        r[..4].copy_from_slice(&request[..4]);
        r[4..4 + params.len()].copy_from_slice(params);
        r
    }

    impl LogitechTransport for Fixture {
        fn exchange(&mut self, request: &[u8; 20], timeout: Duration) -> Result<Vec<u8>, String> {
            assert!(!timeout.is_zero() && timeout <= Duration::from_millis(350), "finite timeout");
            if self.offline {
                return Err("offline fixture".into());
            }
            let feature = request[2];
            let function = request[3] >> 4;
            Ok(match (feature, function) {
                (0, 1) => reply(request, &[4, 5, if self.wrong_ping { 0 } else { request[6] }]),
                (0, 0) => {
                    let id = ((request[4] as u16) << 8) | request[5] as u16;
                    reply(
                        request,
                        &[
                            if id == 5 {
                                3
                            } else if id == 0x1004 {
                                9
                            } else {
                                0
                            },
                            0,
                            0,
                        ],
                    )
                }
                (3, 2) => reply(request, &[self.kind]),
                (3, 0) => reply(request, &[self.name.len() as u8]),
                (3, 1) => {
                    self.name_reads += 1;
                    let bytes = self.name.as_bytes();
                    let start = request[4] as usize;
                    let end = (start + 16).min(bytes.len());
                    reply(request, &bytes[start..end])
                }
                (9, 0) => {
                    self.battery_reads += 1;
                    reply(request, &[0x0F, 3])
                }
                (9, 1) => {
                    self.battery_reads += 1;
                    reply(request, &[73, 4, 1, 1])
                }
                _ => panic!("Unexpected command: {:02X?}", request),
            })
        }
    }

    #[test]
    fn device_discovery() {
        let endpoint = LogitechEndpoint {
            path: "fixture-device".into(),
            container_id: Some("fixture-container".into()),
            product_id: 0xC548,
            input_length: 20,
            output_length: 20,
        };
        let mut log = String::new();
        let mut mouse = Fixture::new();
        let v = read_device(&mut mouse, &endpoint, 2, Instant::now(), &mut log).unwrap();
        assert_eq!((v.percentage, v.is_charging, v.provider.as_str()), (Some(73), Some(true), "Logitech"));
        assert_eq!(v.device_name, mouse.name);
        assert_eq!(mouse.name_reads, 3);
        assert_eq!(v.device_id.as_deref(), Some("logitech:fixture-device:02"));
        assert!(v.container_id.is_none());
        let mut direct = Fixture::new();
        let v = read_device(&mut direct, &endpoint, 0xFF, Instant::now(), &mut log).unwrap();
        assert_eq!(v.container_id.as_deref(), Some("fixture-container"));
        assert!(v.device_id.unwrap().ends_with(":FF"));
        let mut keyboard = Fixture { kind: 0, ..Fixture::new() };
        assert!(read_device(&mut keyboard, &endpoint, 1, Instant::now(), &mut log).is_none());
        assert_eq!(keyboard.battery_reads, 0);
        let mut receiver = Fixture { kind: 7, ..Fixture::new() };
        assert!(read_device(&mut receiver, &endpoint, 0xFF, Instant::now(), &mut log).is_none());
        let mut offline = Fixture { offline: true, ..Fixture::new() };
        assert!(read_device(&mut offline, &endpoint, 6, Instant::now(), &mut log).is_none());
        assert_eq!(offline.battery_reads, 0);
        let mut stale = Fixture { wrong_ping: true, ..Fixture::new() };
        assert!(read_device(&mut stale, &endpoint, 1, Instant::now(), &mut log).is_none());
        assert!(is_mouse(3) && is_mouse(5) && !is_mouse(0) && !is_mouse(8));
    }

    #[test]
    fn software_ids_stay_in_range() {
        for _ in 0..100 {
            let id = next_software_id();
            assert!((1..=15).contains(&id));
        }
    }
}
