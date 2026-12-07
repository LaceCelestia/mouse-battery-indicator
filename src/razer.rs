//! Razer battery reader.
//!
//! Protocol facts: OpenRazer driver/razercommon.h and razermouse_driver.c;
//! Windows mouse-collection access: github.com/damianyoko/viper-tray.
//! All command construction is restricted to the two battery GET commands.

use crate::model::{BatteryReading, BatteryScan};

pub const REPORT_LENGTH: usize = 91;
pub const BATTERY_COMMAND: u8 = 0x80;
pub const CHARGING_COMMAND: u8 = 0x84;

fn valid_transaction(transaction: u8) -> bool {
    matches!(transaction, 0x1F | 0x3F | 0xFF)
}

pub fn create_request(command: u8, length: usize, transaction: u8) -> Result<Vec<u8>, &'static str> {
    if command != BATTERY_COMMAND && command != CHARGING_COMMAND {
        return Err("command");
    }
    if !(REPORT_LENGTH..=4096).contains(&length) {
        return Err("length");
    }
    if !valid_transaction(transaction) {
        return Err("transaction");
    }
    let mut report = vec![0u8; length];
    report[2] = transaction;
    report[6] = 2;
    report[7] = 7;
    report[8] = command;
    report[89] = checksum(&report);
    Ok(report)
}

pub fn checksum(report: &[u8]) -> u8 {
    report[3..=88].iter().fold(0u8, |acc, b| acc ^ b)
}

pub fn try_parse(report: &[u8], command: u8, transaction: u8) -> Result<u8, String> {
    if command != BATTERY_COMMAND && command != CHARGING_COMMAND {
        return Err("許可されていないコマンドです。".into());
    }
    if !valid_transaction(transaction) {
        return Err("未対応のトランザクションです。".into());
    }
    if report.len() < REPORT_LENGTH {
        return Err("応答が短すぎます。".into());
    }
    if report[0] != 0
        || report[2] != transaction
        || report[3] != 0
        || report[4] != 0
        || report[5] != 0
        || report[6] != 2
        || report[7] != 7
        || report[8] != command
        || report[90] != 0
    {
        return Err("応答のヘッダーが問い合わせと一致しません。".into());
    }
    if checksum(report) != report[89] {
        return Err("応答のチェックサムが一致しません。".into());
    }
    if report[1] != 2 {
        return Err(status_description(report[1]));
    }
    if command == CHARGING_COMMAND && report[10] > 1 {
        return Err("充電状態の値が不正です。".into());
    }
    Ok(report[10])
}

pub fn to_percentage(value: u8) -> i32 {
    (value as i32 * 100 + 127) / 255
}

fn status_description(status: u8) -> String {
    match status {
        0 => "マウスの応答がまだ準備されていません。".into(),
        1 => "マウスが別の処理を実行中です。".into(),
        3 => "マウスが問い合わせに失敗しました。".into(),
        4 => "マウスから応答がありません。スリープや接続を確認してください。".into(),
        5 => "マウスがこの問い合わせに対応していません。".into(),
        _ => format!("マウスが不明な状態を返しました (0x{status:02X})。"),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RazerProduct {
    pub name: String,
    pub transaction: u8,
    pub wired: bool,
    pub rechargeable: bool,
    pub response_delay_ms: u64,
}

fn product(name: &str, transaction: u8, wired: bool, rechargeable: bool) -> RazerProduct {
    product_with_delay(name, transaction, wired, rechargeable, 80)
}

fn product_with_delay(name: &str, transaction: u8, wired: bool, rechargeable: bool, delay: u64) -> RazerProduct {
    RazerProduct { name: format!("Razer {name}"), transaction, wired, rechargeable, response_delay_ms: delay }
}

/// Model IDs and the two battery command transaction IDs are facts from:
/// https://github.com/openrazer/openrazer/blob/master/driver/razermouse_driver.h
/// https://github.com/openrazer/openrazer/blob/master/driver/razermouse_driver.c
/// (razer_attr_read_charge_level / razer_attr_read_charge_status).
pub fn product_for(pid: u16) -> Option<RazerProduct> {
    Some(match pid {
        0x007A => product("Viper Ultimate", 0xFF, true, true),
        0x007B => product("Viper Ultimate", 0xFF, false, true),
        0x007C => product("DeathAdder V2 Pro", 0x3F, true, true),
        0x007D => product("DeathAdder V2 Pro", 0x3F, false, true),
        0x0083 => product("Basilisk X HyperSpeed", 0xFF, false, false),
        0x0086 => product("Basilisk Ultimate", 0x1F, true, true),
        0x0088 => product("Basilisk Ultimate", 0x1F, false, true),
        0x008F => product("Naga Pro", 0x1F, true, true),
        0x0090 => product("Naga Pro", 0x1F, false, true),
        0x0094 => product_with_delay("Orochi V2", 0x1F, false, false, 400),
        0x009C => product("DeathAdder V2 X HyperSpeed", 0x1F, false, false),
        0x009E => product("Viper Mini Signature Edition", 0x1F, true, true),
        0x009F => product("Viper Mini Signature Edition", 0x1F, false, true),
        0x00A5 => product("Viper V2 Pro", 0x1F, true, true),
        0x00A6 => product("Viper V2 Pro", 0x1F, false, true),
        0x00A7 => product("Naga V2 Pro", 0x1F, true, true),
        0x00A8 => product("Naga V2 Pro", 0x1F, false, true),
        0x00AA => product("Basilisk V3 Pro", 0x1F, true, true),
        0x00AB => product("Basilisk V3 Pro", 0x1F, false, true),
        0x00AF => product("Cobra Pro", 0x1F, true, true),
        0x00B0 => product("Cobra Pro", 0x1F, false, true),
        0x00B4 => product("Naga V2 HyperSpeed", 0x1F, false, false),
        0x00B6 | 0x00C2 => product("DeathAdder V3 Pro", 0x1F, true, true),
        0x00B7 | 0x00C3 => product("DeathAdder V3 Pro", 0x1F, false, true),
        0x00B8 => product("Viper V3 HyperSpeed", 0x1F, false, false),
        0x00B9 => product("Basilisk V3 X HyperSpeed", 0x1F, false, false),
        0x00C0 => product("Viper V3 Pro", 0x1F, true, true),
        0x00C1 => product("Viper V3 Pro", 0x1F, false, true),
        0x00C4 => product("DeathAdder V3 HyperSpeed", 0x1F, true, true),
        0x00C5 => product("DeathAdder V3 HyperSpeed", 0x1F, false, true),
        0x00CC => product("Basilisk V3 Pro 35K", 0x1F, true, true),
        0x00CD => product("Basilisk V3 Pro 35K", 0x1F, false, true),
        _ => return None,
    })
}

/// Containers identify physical devices, whereas model names do not.
/// A complete interface path remains unique if Windows has no container ID.
pub fn device_identity(path: &str, container_id: Option<&str>) -> String {
    let source = match container_id {
        Some(c) if !c.is_empty() => c,
        _ => path,
    };
    format!("razer:{}", source.to_lowercase())
}

/// Extracts the PID from a `...vid_1532&pid_XXXX...` interface path.
pub fn pid_from_path(lower_path: &str) -> Option<u16> {
    let position = lower_path.find("pid_")?;
    let digits = lower_path.get(position + 4..position + 8)?;
    u16::from_str_radix(digits, 16).ok()
}

pub fn unavailable(detail: &str) -> BatteryReading {
    BatteryReading {
        connected: false,
        device_name: "Razer マウス".into(),
        connection: "未接続 / 取得待ち".into(),
        provider: "Razer".into(),
        detail: detail.into(),
        ..Default::default()
    }
}

#[cfg(windows)]
pub use reader::RazerBatteryReader;

#[cfg(not(windows))]
pub struct RazerBatteryReader;

#[cfg(not(windows))]
impl RazerBatteryReader {
    pub fn new() -> Self {
        RazerBatteryReader
    }
    pub fn scan(&self) -> BatteryScan {
        BatteryScan::diagnostic("Razer: Windows only")
    }
}

#[cfg(windows)]
mod reader {
    use super::*;
    use crate::native::*;
    use crate::worker::{Outcome, SingleFlight};
    use chrono::Local;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::fmt::Write;
    use std::thread::sleep;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Devices::HumanInterfaceDevice::{HidD_GetFeature, HidD_SetFeature};

    const QUERY_BUDGET: Duration = Duration::from_millis(4000);

    pub struct RazerBatteryReader {
        flight: SingleFlight<BatteryScan>,
    }

    impl Default for RazerBatteryReader {
        fn default() -> Self {
            Self::new()
        }
    }

    impl RazerBatteryReader {
        pub fn new() -> Self {
            RazerBatteryReader { flight: SingleFlight::new() }
        }

        pub fn scan(&self) -> BatteryScan {
            // Keep at most one driver worker. A timed-out operation is discarded,
            // even if it later completes; never publish values from an earlier scan.
            match self.flight.run(Duration::from_millis(5000), scan_core) {
                Outcome::Done(scan) => scan,
                Outcome::Busy => BatteryScan::diagnostic("前回の USB 問い合わせの終了を待っています。"),
                Outcome::TimedOut => BatteryScan::diagnostic("USB からの応答が遅れているため、今回の残量は表示できません。"),
            }
        }
    }

    struct HidPath {
        path: String,
        container_id: Option<String>,
        product: RazerProduct,
    }

    fn scan_core() -> BatteryScan {
        let mut result = BatteryScan::default();
        let mut log = String::new();
        let deadline = Instant::now();
        {
            // Preserve the mutex name used by previous versions and diagnostics.
            let mutex = NamedMutex::acquire("Local\\RazerViperV3BatteryIndicator.HidQuery", Duration::from_millis(800));
            if !mutex.owned() {
                log.push_str("別の残量取得が実行中です。少し待って更新してください。\r\n");
            } else {
                scan_devices(&mut result, &mut log, deadline);
            }
        }
        let _ = write!(log, "問い合わせ時間: {} ms\r\n", deadline.elapsed().as_millis());
        result.diagnostic = log;
        result
    }

    fn scan_devices(result: &mut BatteryScan, log: &mut String, deadline: Instant) {
        let paths = match enumerate_paths(log) {
            Ok(paths) => paths,
            Err(message) => {
                log.push_str(&message);
                log.push_str("\r\n");
                return;
            }
        };
        let mut index_by_identity: HashMap<String, usize> = HashMap::new();
        let mut candidates = 0;
        for endpoint in paths {
            let identity = device_identity(&endpoint.path, endpoint.container_id.as_deref());
            if let Some(&i) = index_by_identity.get(&identity) {
                if result.readings[i].percentage.is_some() {
                    continue;
                }
            }
            let handle = open_device(&endpoint.path, 0, false);
            if !handle.is_valid() {
                let _ = write!(log, "{}\r\n", win32_error("デバイスを開けません", last_error()));
                continue;
            }
            let Some(attributes) = attributes(&handle) else { continue };
            if attributes.vendor_id != 0x1532 {
                continue;
            }
            let Some(product) = product_for(attributes.product_id) else { continue };
            let Some(caps) = Preparsed::get(&handle).and_then(|p| p.caps()) else { continue };
            let _ = write!(
                log,
                "VID 1532 / PID {:04X} ({}): UsagePage={}, Usage={}, FeatureReport={}\r\n",
                attributes.product_id, product.name, caps.usage_page, caps.usage, caps.feature_length
            );
            // Battery commands are sent only to known models' mouse collections.
            let feature_length = caps.feature_length as usize;
            if caps.usage_page != 1 || caps.usage != 2 || !(REPORT_LENGTH..=4096).contains(&feature_length) {
                continue;
            }
            let index = *index_by_identity.entry(identity.clone()).or_insert_with(|| {
                result.readings.push(BatteryReading {
                    device_id: Some(identity.clone()),
                    provider: "Razer".into(),
                    container_id: endpoint.container_id.clone(),
                    device_name: product.name.clone(),
                    connection: if product.wired { "USB 有線" } else { "USB ワイヤレス" }.into(),
                    detail: "残量を取得できません。マウスの電源やスリープ状態を確認してください。".into(),
                    ..Default::default()
                });
                result.readings.len() - 1
            });
            let existing = &mut result.readings[index];
            candidates += 1;
            if candidates > 32 || deadline.elapsed() >= QUERY_BUDGET {
                existing.detail = "今回の問い合わせ時間内に残量を取得できませんでした。".into();
                continue;
            }
            let level = match query(&handle, feature_length, BATTERY_COMMAND, &product, deadline, log) {
                Ok(level) => level,
                Err(error) => {
                    existing.detail = error;
                    continue;
                }
            };
            let mut charging = if product.rechargeable { None } else { Some(false) };
            let mut charging_error = None;
            if product.rechargeable {
                match query(&handle, feature_length, CHARGING_COMMAND, &product, deadline, log) {
                    Ok(value) => charging = Some(value == 1),
                    Err(error) => charging_error = Some(error),
                }
            }
            existing.connected = true;
            existing.percentage = Some(to_percentage(level));
            existing.is_charging = charging;
            existing.detail = if charging_error.is_none() {
                "マウスから取得しました。"
            } else {
                "残量を取得しました。充電状態は取得できません。"
            }
            .into();
            existing.timestamp = Local::now();
        }
        if result.readings.is_empty() {
            log.push_str("対応する Razer マウスが見つかりません。USB 接続を確認してください。\r\n");
        }
    }

    fn query(
        handle: &OwnedHandle,
        length: usize,
        command: u8,
        product: &RazerProduct,
        deadline: Instant,
        log: &mut String,
    ) -> Result<u8, String> {
        let mut error = "問い合わせの制限時間を超えました。".to_string();
        let delay = Duration::from_millis(product.response_delay_ms);
        for attempt in 0..2 {
            if deadline.elapsed() >= QUERY_BUDGET {
                break;
            }
            let request = create_request(command, length, product.transaction).map_err(|e| e.to_string())?;
            if !unsafe { HidD_SetFeature(handle.raw(), request.as_ptr() as *const c_void, request.len() as u32) } {
                error = win32_error("問い合わせを送信できません", last_error());
                let _ = write!(log, "{error}\r\n");
                break;
            }
            for _poll in 0..3 {
                if deadline.elapsed() + delay >= QUERY_BUDGET {
                    break;
                }
                sleep(delay);
                let mut response = vec![0u8; length];
                if !unsafe { HidD_GetFeature(handle.raw(), response.as_mut_ptr() as *mut c_void, response.len() as u32) } {
                    error = win32_error("応答を取得できません", last_error());
                    let _ = write!(log, "{error}\r\n");
                    break;
                }
                let parsed = try_parse(&response, command, product.transaction);
                let head: Vec<String> = response[..11].iter().map(|b| format!("{b:02X}")).collect();
                let _ = write!(
                    log,
                    "07/{command:02X} 応答: {}, CRC={:02X} / {}\r\n",
                    head.join("-"),
                    response[89],
                    match &parsed {
                        Ok(_) => "OK".to_string(),
                        Err(e) => e.clone(),
                    }
                );
                match parsed {
                    Ok(value) => return Ok(value),
                    Err(e) => error = e,
                }
                // Busy/unprepared can finish without resending. Other replies require a fresh request.
                if response[1] != 0 && response[1] != 1 {
                    break;
                }
            }
            if attempt == 0 {
                sleep(Duration::from_millis(60));
            }
        }
        Err(error)
    }

    fn enumerate_paths(log: &mut String) -> Result<Vec<HidPath>, String> {
        // Errors are logged; an empty list then reports that no mouse was found.
        let mut paths = Vec::new();
        let outcome = for_each_hid_interface(Instant::now(), None, |step| {
            if let EnumStep::Interface(interface) = step {
                let lower = interface.path.to_lowercase();
                if lower.contains("vid_1532&") {
                    if let Some(product) = pid_from_path(&lower).and_then(product_for) {
                        paths.push(HidPath { path: interface.path, container_id: interface.container_id, product });
                    }
                }
            }
            true
        });
        if let Err(code) = outcome {
            let _ = write!(log, "{}\r\n", win32_error("HID の列挙に失敗しました", code));
        }
        // Prefer a directly connected mouse if the receiver is also plugged in.
        paths.sort_by(|a, b| {
            let rank = (!a.product.wired).cmp(&!b.product.wired);
            rank.then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
        });
        let _ = write!(log, "対応する HID インターフェース: {}\r\n", paths.len());
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(command: u8, value: u8, transaction: u8) -> Vec<u8> {
        let mut r = vec![0u8; REPORT_LENGTH];
        r[1] = 2;
        r[2] = transaction;
        r[6] = 2;
        r[7] = 7;
        r[8] = command;
        r[10] = value;
        r[89] = checksum(&r);
        r
    }

    #[test]
    fn request_layout_and_checksums() {
        let request = create_request(0x80, 91, 0x1F).unwrap();
        assert_eq!(&request[..11], &[0, 0, 0x1F, 0, 0, 0, 2, 7, 0x80, 0, 0]);
        assert_eq!(request[89], 0x85);
        assert_eq!(request[90], 0);
        assert_eq!(create_request(0x84, 91, 0x1F).unwrap()[89], 0x81);
        assert!(create_request(0x83, 91, 0x1F).is_err(), "non-read command must be refused");
        assert!(create_request(0x80, 90, 0x1F).is_err(), "short request must be refused");
        assert!(create_request(0x80, 91, 0x00).is_err(), "unsupported transaction");
        for transaction in [0x1F, 0x3F, 0xFF] {
            for command in [0x80, 0x84] {
                let request = create_request(command, 91, transaction).unwrap();
                assert_eq!(request[2], transaction);
                assert_eq!(request[89], if command == 0x80 { 0x85 } else { 0x81 }, "transaction independent checksum");
                assert!(try_parse(&response(command, 1, transaction), command, transaction).is_ok());
                let wrong = if transaction == 0x1F { 0x3F } else { 0x1F };
                assert!(try_parse(&response(command, 1, wrong), command, transaction).is_err());
                let mut bad = response(command, 1, transaction);
                bad[89] ^= 1;
                assert!(try_parse(&bad, command, transaction).is_err(), "checksum not enforced");
                let mut busy = response(command, 1, transaction);
                busy[1] = 1;
                busy[89] = checksum(&busy);
                assert!(try_parse(&busy, command, transaction).is_err(), "busy response became fresh reading");
            }
        }
        assert!(try_parse(&response(0x80, 1, 0x00), 0x80, 0x00).is_err());
    }

    #[test]
    fn parse_values_and_rejections() {
        assert_eq!(try_parse(&response(0x80, 128, 0x1F), 0x80, 0x1F), Ok(128));
        assert_eq!(try_parse(&response(0x80, 0, 0x1F), 0x80, 0x1F), Ok(0));
        assert_eq!(try_parse(&response(0x80, 255, 0x1F), 0x80, 0x1F), Ok(255));
        assert_eq!(try_parse(&response(0x84, 1, 0x1F), 0x84, 0x1F), Ok(1));
        assert_eq!(try_parse(&response(0x84, 0, 0x1F), 0x84, 0x1F), Ok(0));
        assert!(try_parse(&response(0x84, 2, 0x1F), 0x84, 0x1F).is_err(), "charging value > 1");
        assert!(try_parse(&response(0x80, 1, 0x1F)[..90], 0x80, 0x1F).is_err(), "short");
        let mut header = response(0x80, 1, 0x1F);
        header[90] = 1;
        assert!(try_parse(&header, 0x80, 0x1F).is_err());
        let mut other = response(0x80, 1, 0x1F);
        other[8] = 0x84;
        other[89] = checksum(&other);
        assert!(try_parse(&other, 0x80, 0x1F).is_err(), "reply to a different command");
        for status in [0u8, 1, 3, 4, 5, 9] {
            let mut r = response(0x80, 50, 0x1F);
            r[1] = status;
            r[89] = checksum(&r);
            assert!(try_parse(&r, 0x80, 0x1F).is_err());
        }
    }

    #[test]
    fn percentage_conversion() {
        assert_eq!(to_percentage(0), 0);
        assert_eq!(to_percentage(255), 100);
        assert_eq!(to_percentage(128), 50);
        let mut previous = 0;
        for v in 0..=255u8 {
            let p = to_percentage(v);
            assert!(p >= previous && (0..=100).contains(&p));
            previous = p;
        }
    }

    #[test]
    fn product_table() {
        let check = |pid: u16, name: &str, transaction: u8, wired: bool, rechargeable: bool| {
            let p = product_for(pid).unwrap_or_else(|| panic!("missing PID {pid:04X}"));
            assert_eq!(p.name, format!("Razer {name}"));
            assert_eq!(p.transaction, transaction);
            assert_eq!((p.wired, p.rechargeable), (wired, rechargeable));
        };
        check(0x00C0, "Viper V3 Pro", 0x1F, true, true);
        check(0x00C1, "Viper V3 Pro", 0x1F, false, true);
        check(0x007A, "Viper Ultimate", 0xFF, true, true);
        check(0x007D, "DeathAdder V2 Pro", 0x3F, false, true);
        check(0x0083, "Basilisk X HyperSpeed", 0xFF, false, false);
        check(0x00C2, "DeathAdder V3 Pro", 0x1F, true, true);
        check(0x00CD, "Basilisk V3 Pro 35K", 0x1F, false, true);
        assert!(product_for(0x0094).unwrap().response_delay_ms >= 400);
        for pid in [0x0000u16, 0x00B3, 0x0084, 0xFFFF] {
            assert!(product_for(pid).is_none(), "unknown or wired-only mouse must not get battery commands");
        }
        let supported = (0..=0xFFFFu16).filter(|&p| product_for(p).is_some()).count();
        assert_eq!(supported, 34, "README lists 34 PIDs");
    }

    #[test]
    fn identities() {
        let a = device_identity("HID#one", Some("aaaaaaaa-0000-0000-0000-000000000001"));
        let b = device_identity("HID#two", Some("aaaaaaaa-0000-0000-0000-000000000002"));
        assert_ne!(a, b);
        assert_eq!(a, device_identity("HID#anothercollection", Some("aaaaaaaa-0000-0000-0000-000000000001")));
        assert_ne!(device_identity("HID#first", None), device_identity("HID#second", None));
        assert_eq!(device_identity("HID#first", None), device_identity("hid#FIRST", Some("")));
        assert_eq!(pid_from_path(r"\\?\hid#vid_1532&pid_00c1&mi_00#7&abc"), Some(0x00C1));
        assert_eq!(pid_from_path("vid_1532&pid_0"), None);
    }
}
