//! Windows-reported Bluetooth battery.
//!
//! Windows supplies cached percentages; this provider never opens a GATT session,
//! pairs devices, changes drivers, or guesses a percentage from an unknown value.

use crate::model::{BatteryReading, BatteryScan};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub struct WindowsMouseNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub container_id: Option<String>,
    pub friendly_name: Option<String>,
    pub bus_name: Option<String>,
    pub categories: Option<Vec<String>>,
    pub is_mouse: bool,
    pub present: bool,
    pub status_known: bool,
    pub status: u32,
    pub container_connected: Option<bool>,
    pub percentage: Option<i32>,
}

fn starts_with_ignore_case(value: &str, prefix: &str) -> bool {
    value.len() >= prefix.len() && value.is_char_boundary(prefix.len()) && value[..prefix.len()].eq_ignore_ascii_case(prefix)
}

impl WindowsMouseNode {
    pub fn is_bluetooth(&self) -> bool {
        ["BTHENUM\\", "BTHLE\\", "BTHLEDEVICE\\"].iter().any(|p| starts_with_ignore_case(&self.id, p))
    }

    pub fn is_bluetooth_device_root(&self) -> bool {
        ["BTHENUM\\DEV_", "BTHLE\\DEV_"].iter().any(|p| starts_with_ignore_case(&self.id, p))
    }
}

/// cfg.h: DN_STARTED, DN_HAS_PROBLEM, DN_DEVICE_DISCONNECTED. A remembered
/// Bluetooth devnode can be PRESENT while its wireless link is disconnected.
const UNUSABLE_FLAGS: u32 = 0x0200_0400;

fn key(id: &str) -> String {
    id.to_lowercase()
}

pub fn select(nodes: &[WindowsMouseNode]) -> BatteryScan {
    let mut scan = BatteryScan::default();
    let mut by_id: HashMap<String, &WindowsMouseNode> = HashMap::new();
    for node in nodes {
        if !node.id.is_empty() {
            by_id.insert(key(&node.id), node);
        }
    }
    let mut emitted: HashSet<String> = HashSet::new();
    let mut mice = 0;
    let mut disconnected = 0;
    for mouse in nodes {
        if !mouse.present || !mouse.is_mouse {
            continue;
        }
        let Some(root) = find_root(mouse, &by_id) else { continue };
        mice += 1;
        if !is_usable(mouse) || !is_usable(root) || has_disconnected_ancestor(mouse, root, &by_id) {
            disconnected += 1;
            continue;
        }
        // A game controller can expose an auxiliary mouse collection. Do not
        // claim that its battery belongs to a mouse. Audio/keyboard-only
        // devices never enter here because they have no Mouse class node.
        if has_category(root, "Input.Gaming")
            || has_category(root, "Audio.")
            || (has_category(root, "Input.Keyboard") && !has_category(root, "Input.Mouse"))
        {
            continue;
        }
        if !emitted.insert(key(&root.id)) {
            continue;
        }
        let mut percentage = root.percentage.or(mouse.percentage);
        if percentage.is_none() {
            for sibling in nodes {
                if !sibling.present || sibling.percentage.is_none() || !is_usable(sibling) {
                    continue;
                }
                let same_root = find_root(sibling, &by_id).is_some_and(|r| key(&r.id) == key(&root.id));
                if same_root && !has_disconnected_ancestor(sibling, root, &by_id) {
                    percentage = sibling.percentage;
                    break;
                }
            }
        }
        let container = root.container_id.clone().filter(|c| !c.is_empty()).or_else(|| mouse.container_id.clone());
        scan.readings.push(BatteryReading {
            device_id: Some(format!("windows:{}", root.id.to_lowercase())),
            container_id: container,
            provider: "Windows".into(),
            connected: true,
            device_name: first_name(&[&root.friendly_name, &root.bus_name, &mouse.friendly_name, &mouse.bus_name]),
            connection: "Bluetooth".into(),
            percentage,
            is_charging: None,
            detail: if percentage.is_some() {
                "Windows が最後に受信した残量です。充電状態は取得できません。"
            } else {
                "このマウスの残量を Windows から取得できません。"
            }
            .into(),
            is_approximate: false,
            ..Default::default()
        });
    }
    scan.diagnostic = format!(
        "Windows: Bluetooth mouse collections={mice}, disconnected/unavailable={disconnected}, devices={}. Windows-reported cached battery; charging state unavailable.",
        scan.readings.len()
    );
    scan
}

fn has_category(node: &WindowsMouseNode, prefix: &str) -> bool {
    node.categories.as_ref().is_some_and(|c| c.iter().any(|c| starts_with_ignore_case(c, prefix)))
}

fn is_usable(node: &WindowsMouseNode) -> bool {
    node.present
        && node.status_known
        && node.status & 8 != 0
        && node.status & UNUSABLE_FLAGS == 0
        && node.container_connected != Some(false)
}

fn has_disconnected_ancestor(start: &WindowsMouseNode, root: &WindowsMouseNode, by_id: &HashMap<String, &WindowsMouseNode>) -> bool {
    let mut node = start;
    for _ in 0..16 {
        if node.container_connected == Some(false) || (node.status_known && node.status & UNUSABLE_FLAGS != 0) {
            return true;
        }
        if key(&node.id) == key(&root.id) {
            return false;
        }
        // Classic Bluetooth services are siblings of their DEV_* node
        // beneath the radio. Their shared peripheral container is the link.
        if node.is_bluetooth() && same_container(node, root) {
            return false;
        }
        match node.parent_id.as_deref().filter(|p| !p.is_empty()).and_then(|p| by_id.get(&key(p))) {
            Some(parent) => node = parent,
            None => return true,
        }
    }
    true
}

fn find_root<'a>(start: &'a WindowsMouseNode, by_id: &HashMap<String, &'a WindowsMouseNode>) -> Option<&'a WindowsMouseNode> {
    let mut node = start;
    let mut bluetooth_service: Option<&WindowsMouseNode> = None;
    for _ in 0..16 {
        if node.is_bluetooth_device_root() {
            return Some(node);
        }
        if node.is_bluetooth() {
            bluetooth_service = Some(node);
        } else if bluetooth_service.is_some() {
            break;
        }
        match node.parent_id.as_deref().filter(|p| !p.is_empty()).and_then(|p| by_id.get(&key(p))) {
            Some(parent) => node = parent,
            None => break,
        }
    }
    let service = bluetooth_service?;
    let mut root = None;
    for candidate in by_id.values() {
        if !candidate.is_bluetooth_device_root() || !same_container(candidate, service) {
            continue;
        }
        if root.is_some() {
            return None; // Ambiguous container: never cross devices.
        }
        root = Some(*candidate);
    }
    root
}

fn same_container(left: &WindowsMouseNode, right: &WindowsMouseNode) -> bool {
    match (&left.container_id, &right.container_id) {
        (Some(l), Some(r)) if !l.is_empty() && !r.is_empty() => l.to_lowercase() == r.to_lowercase(),
        _ => false,
    }
}

fn first_name(names: &[&Option<String>]) -> String {
    names.iter().filter_map(|n| n.as_deref()).find(|n| !n.trim().is_empty()).map(String::from).unwrap_or_else(|| "Bluetooth マウス".into())
}

/// DEVPROP_TYPE_BYTE only: other integers, text, arrays, empty properties and
/// the Windows unknown sentinel 101 must not turn into invented percentages.
pub fn parse_percentage(kind: u32, data: Option<&[u8]>) -> Option<i32> {
    match data {
        Some([value]) if kind == 3 && *value <= 100 => Some(*value as i32),
        _ => None,
    }
}

#[cfg(windows)]
pub use reader::WindowsBatteryReader;

#[cfg(not(windows))]
pub struct WindowsBatteryReader;

#[cfg(not(windows))]
impl WindowsBatteryReader {
    pub fn new() -> Self {
        WindowsBatteryReader
    }
    pub fn scan(&self) -> BatteryScan {
        BatteryScan::diagnostic("Windows: Windows only")
    }
}

#[cfg(windows)]
mod reader {
    use super::*;
    use crate::model::guid_from_bytes;
    use crate::native::{from_wide, last_error};
    use crate::worker::{catch, Outcome, SingleFlight};
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows_sys::Win32::Devices::Properties::DEVPROPTYPE;
    use windows_sys::Win32::Foundation::{DEVPROPKEY, ERROR_NO_MORE_ITEMS, INVALID_HANDLE_VALUE};

    const fn key(fmtid: u128, pid: u32) -> DEVPROPKEY {
        DEVPROPKEY { fmtid: GUID::from_u128(fmtid), pid }
    }

    const MOUSE_CLASS: GUID = GUID::from_u128(0x4d36e96f_e325_11ce_bfc1_08002be10318);
    const PARENT: DEVPROPKEY = key(0x4340a6c5_93fa_4706_972c_7b648008a5a7, 8);
    const CONTAINER: DEVPROPKEY = key(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c, 2);
    const IN_COMPUTER_CONTAINER: DEVPROPKEY = key(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c, 4);
    const FRIENDLY_NAME: DEVPROPKEY = key(0xa45c254e_df1c_4efd_8020_67d146a850e0, 14);
    const BUS_NAME: DEVPROPKEY = key(0x540b947e_8b40_45bc_a8a2_6a0b894cbda2, 4);
    const CATEGORY: DEVPROPKEY = key(0x78c34fc8_104a_4aca_9ea4_524d52996e57, 90);
    const IS_CONNECTED: DEVPROPKEY = key(0x78c34fc8_104a_4aca_9ea4_524d52996e57, 55);
    /// Documented System.Devices.BatteryLife (propkey.h).
    /// https://learn.microsoft.com/windows/win32/properties/props-system-devices-batterylife
    const BATTERY_LIFE: DEVPROPKEY = key(0x49cd1f76_5626_4b17_a4e8_18b4aa1a2213, 10);
    /// Compatibility property exposed by the Windows Bluetooth stack. Its GUID
    /// is not a published SDK contract. Original working implementation:
    /// https://github.com/muedsa/BluetoothLEBatteryMonitor
    const BLUETOOTH_BATTERY: DEVPROPKEY = key(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5, 2);

    pub struct WindowsBatteryReader {
        flight: SingleFlight<BatteryScan>,
    }

    impl Default for WindowsBatteryReader {
        fn default() -> Self {
            Self::new()
        }
    }

    impl WindowsBatteryReader {
        pub fn new() -> Self {
            WindowsBatteryReader { flight: SingleFlight::new() }
        }

        pub fn scan(&self) -> BatteryScan {
            // Only the call that starts a scan may use its result. A worker
            // surviving an earlier timeout must never supply a later refresh.
            match self.flight.run(Duration::from_millis(3000), scan_core) {
                Outcome::Done(scan) => scan,
                Outcome::Busy => BatteryScan::diagnostic("Windows: 前回のデバイス情報取得の終了を待っています。"),
                Outcome::TimedOut => BatteryScan::diagnostic("Windows: デバイス情報の取得がタイムアウトしました。"),
            }
        }
    }

    fn scan_core() -> BatteryScan {
        match catch(enumerate) {
            Ok(Ok((nodes, diagnostic))) => {
                let mut result = select(&nodes);
                result.diagnostic = format!("{diagnostic}\r\n{}", result.diagnostic);
                result
            }
            Ok(Err(message)) | Err(message) => BatteryScan::diagnostic(format!("Windows: {message}")),
        }
    }

    fn enumerate() -> Result<(Vec<WindowsMouseNode>, String), String> {
        let mut result = Vec::new();
        let timer = Instant::now();
        let set = unsafe { SetupDiGetClassDevsW(null(), null(), null_mut(), DIGCF_PRESENT | DIGCF_ALLCLASSES) };
        if set == INVALID_HANDLE_VALUE as isize || set == -1 {
            return Err(crate::native::error_message(last_error()));
        }
        let mut failure = None;
        let mut index = 0u32;
        while index < 4096 && timer.elapsed() < Duration::from_millis(2500) {
            let mut info: SP_DEVINFO_DATA = unsafe { zeroed() };
            info.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
            if unsafe { SetupDiEnumDeviceInfo(set, index, &mut info) } == 0 {
                let error = last_error();
                if error != ERROR_NO_MORE_ITEMS {
                    failure = Some(crate::native::error_message(error));
                }
                break;
            }
            index += 1;
            let mut id = [0u16; 1024];
            let mut required = 0u32;
            if unsafe { SetupDiGetDeviceInstanceIdW(set, &info, id.as_mut_ptr(), id.len() as u32, &mut required) } == 0 {
                continue;
            }
            let dev = info.DevInst;
            let mut node = WindowsMouseNode {
                id: from_wide(&id),
                is_mouse: same_guid(&info.ClassGuid, &MOUSE_CLASS),
                present: true,
                ..Default::default()
            };
            node.parent_id = read_string(dev, &PARENT, 18);
            let mut status = 0u32;
            let mut problem = 0u32;
            node.status_known = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, dev, 0) } == CR_SUCCESS;
            node.status = status;
            if node.is_mouse || node.is_bluetooth() || starts_with_ignore_case(&node.id, "HID\\") {
                node.container_id = read_container(dev);
                node.friendly_name = read_string(dev, &FRIENDLY_NAME, 18);
                node.bus_name = read_string(dev, &BUS_NAME, 18);
                node.categories =
                    read_string(dev, &CATEGORY, 0x2012).map(|c| c.split('\0').filter(|s| !s.is_empty()).map(String::from).collect());
                node.container_connected = read_boolean(dev, &IS_CONNECTED);
                let (kind, data) = read_property(dev, &BATTERY_LIFE);
                node.percentage = parse_percentage(kind, data.as_deref());
                if node.percentage.is_none() {
                    let (kind, data) = read_property(dev, &BLUETOOTH_BATTERY);
                    node.percentage = parse_percentage(kind, data.as_deref());
                }
            }
            result.push(node);
        }
        unsafe { SetupDiDestroyDeviceInfoList(set) };
        if let Some(message) = failure {
            return Err(message);
        }
        let mut diagnostic = format!("Windows PnP: {} present nodes, {} ms.", result.len(), timer.elapsed().as_millis());
        if timer.elapsed() >= Duration::from_millis(2500) || result.len() >= 4096 {
            diagnostic.push_str(" Enumeration limit reached.");
        }
        Ok((result, diagnostic))
    }

    fn read_container(dev: u32) -> Option<String> {
        if read_boolean(dev, &IN_COMPUTER_CONTAINER) == Some(true) {
            return None;
        }
        let (kind, bytes) = read_property(dev, &CONTAINER);
        let bytes: [u8; 16] = bytes?.try_into().ok()?;
        if kind != 13 {
            return None;
        }
        let guid = guid_from_bytes(&bytes);
        if guid == "00000000-0000-0000-0000-000000000000" || guid == "00000000-0000-0000-ffff-ffffffffffff" {
            return None;
        }
        Some(guid)
    }

    fn read_boolean(dev: u32, key: &DEVPROPKEY) -> Option<bool> {
        match read_property(dev, key) {
            (17, Some(bytes)) if bytes.len() == 1 => Some(bytes[0] != 0),
            _ => None,
        }
    }

    fn read_string(dev: u32, key: &DEVPROPKEY, expected: u32) -> Option<String> {
        let (kind, bytes) = read_property(dev, key);
        let bytes = bytes?;
        if kind != expected || bytes.len() < 2 || bytes.len() % 2 != 0 {
            return None;
        }
        let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
    }

    fn read_property(dev: u32, key: &DEVPROPKEY) -> (u32, Option<Vec<u8>>) {
        let mut kind: DEVPROPTYPE = 0;
        let mut length = 0u32;
        let code = unsafe { CM_Get_DevNode_PropertyW(dev, key, &mut kind, null_mut(), &mut length, 0) };
        if code != CR_BUFFER_SMALL || length == 0 || length > 16384 {
            return (kind, None);
        }
        let mut bytes = vec![0u8; length as usize];
        let expected = length;
        if unsafe { CM_Get_DevNode_PropertyW(dev, key, &mut kind, bytes.as_mut_ptr(), &mut length, 0) } != CR_SUCCESS || length != expected
        {
            return (kind, None);
        }
        (kind, Some(bytes))
    }
}

#[cfg(windows)]
fn same_guid(a: &windows_sys::core::GUID, b: &windows_sys::core::GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, parent: Option<&str>, container: &str) -> WindowsMouseNode {
        WindowsMouseNode {
            id: id.into(),
            parent_id: parent.map(String::from),
            container_id: Some(container.into()),
            present: true,
            status_known: true,
            status: 8,
            ..Default::default()
        }
    }

    fn fixture(low_energy: bool) -> Vec<WindowsMouseNode> {
        // Real Windows topology: classic profile and DEV_* nodes are siblings
        // under the radio; LE GATT services are children of the peripheral node.
        let radio = node("BTH\\MS_BTHBRB\\RADIO", None, "radio");
        let mut root =
            node(&format!("{}\\DEV_001122334455\\DEVICE", if low_energy { "BTHLE" } else { "BTHENUM" }), Some(&radio.id), "mouse-a");
        root.friendly_name = Some("Example Bluetooth Mouse".into());
        root.categories = Some(vec!["Input.Mouse".into()]);
        let service_prefix = if low_energy { "BTHLEDEVICE" } else { "BTHENUM" };
        let service_parent = if low_energy { root.id.clone() } else { radio.id.clone() };
        let service = node(&format!("{service_prefix}\\{{HID-SERVICE}}\\MOUSE-A"), Some(&service_parent), "mouse-a");
        let mut mouse = node("HID\\MOUSE-A\\COL01", Some(&service.id), "mouse-a");
        mouse.is_mouse = true;
        mouse.friendly_name = Some("HID-compliant mouse".into());
        let mut battery = node(&format!("{service_prefix}\\{{BATTERY-SERVICE}}\\MOUSE-A"), Some(&service_parent), "mouse-a");
        battery.percentage = Some(37);
        vec![radio, root, service, mouse, battery]
    }

    #[test]
    fn percentages() {
        assert_eq!(parse_percentage(3, Some(&[0])), Some(0));
        assert_eq!(parse_percentage(3, Some(&[100])), Some(100));
        assert_eq!(parse_percentage(3, Some(&[101])), None);
        assert_eq!(parse_percentage(3, Some(&[255])), None);
        assert_eq!(parse_percentage(3, None), None);
        assert_eq!(parse_percentage(3, Some(&[])), None);
        assert_eq!(parse_percentage(7, Some(&[37, 0, 0, 0])), None);
        assert_eq!(parse_percentage(0x1003, Some(&[37])), None);
    }

    #[test]
    fn selection() {
        for le in [false, true] {
            let mut nodes = fixture(le);
            let scan = select(&nodes);
            assert_eq!(scan.readings.len(), 1);
            assert_eq!(scan.readings[0].percentage, Some(37), "related battery service {le}");
            assert_eq!(scan.readings[0].device_name, "Example Bluetooth Mouse");
            assert_eq!(scan.readings[0].is_charging, None);
            let mut second = node("HID\\MOUSE-A\\COL02", Some(&nodes[2].id.clone()), "mouse-a");
            second.is_mouse = true;
            nodes.push(second);
            assert_eq!(select(&nodes).readings.len(), 1, "dedup mouse collections");
            nodes[1].status |= 0x0200_0000;
            assert_eq!(select(&nodes).readings.len(), 0, "present but disconnected physical mouse");
            nodes[1].status = 8;
            nodes[2].status |= 0x0200_0000;
            assert_eq!(select(&nodes).readings.len(), 0, "disconnected HID service");
            nodes[2].status = 8;
            nodes[1].container_connected = Some(false);
            assert_eq!(select(&nodes).readings.len(), 0, "explicit disconnected metadata");
            nodes[1].container_connected = None;
            nodes[4].container_id = Some("headset-b".into());
            nodes[4].parent_id = Some(nodes[0].id.clone());
            let scan = select(&nodes);
            assert!(scan.readings.len() == 1 && scan.readings[0].percentage.is_none(), "same radio cannot donate headset battery");
            for category in ["Input.Gaming", "Input.Keyboard", "Audio.Headphones"] {
                nodes[1].categories = Some(vec![category.into()]);
                assert_eq!(select(&nodes).readings.len(), 0, "{category} auxiliary mouse excluded");
            }
        }
        let mut keyboard = fixture(true);
        keyboard[3].is_mouse = false;
        assert!(select(&keyboard).readings.is_empty());
        let mut absent = fixture(true);
        absent[3].present = false;
        assert!(select(&absent).readings.is_empty());
        let mut unknown = fixture(true);
        unknown[1].status_known = false;
        assert!(select(&unknown).readings.is_empty());

        let mut two = fixture(true);
        let mut other = fixture(true);
        for n in other.iter_mut() {
            n.id = n.id.replace("MOUSE-A", "MOUSE-B").replace("001122334455", "AABBCCDDEEFF");
            n.parent_id = n.parent_id.as_ref().map(|p| p.replace("MOUSE-A", "MOUSE-B").replace("001122334455", "AABBCCDDEEFF"));
            n.container_id = n.container_id.as_ref().map(|c| c.replace("mouse-a", "mouse-b"));
        }
        other[4].percentage = Some(82);
        two.extend(other.drain(1..5));
        let multiple = select(&two);
        assert_eq!(multiple.readings.len(), 2);
        assert_eq!(multiple.readings[0].percentage, Some(37));
        assert_eq!(multiple.readings[1].percentage, Some(82));
        assert_ne!(multiple.readings[0].device_id, multiple.readings[1].device_id);
    }
}
