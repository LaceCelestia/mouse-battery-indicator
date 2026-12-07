//! Runs every provider, merges duplicate devices, and chooses the mouse to show.

use crate::model::{eq_ignore_case, non_empty_guid, opt_eq_ignore_case, BatteryReading, BatteryScan};
use crate::worker::{self, catch, Outcome};
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type ScanFn = Arc<dyn Fn() -> BatteryScan + Send + Sync>;

struct ProviderSlot {
    name: String,
    scan: ScanFn,
    /// Set by the worker just before it publishes its result.
    pending: Option<Arc<AtomicBool>>,
    last_devices: Arc<Mutex<Vec<BatteryReading>>>,
}

impl ProviderSlot {
    /// Each provider has at most one worker, including when a driver stops responding.
    fn begin(&mut self) -> Option<Receiver<BatteryScan>> {
        if self.pending.as_ref().is_some_and(|done| !done.load(AtomicOrdering::Acquire)) {
            return None;
        }
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let scan = self.scan.clone();
        let last = self.last_devices.clone();
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        std::thread::Builder::new()
            .name(format!("{}-scan", self.name))
            .spawn(move || {
                let result = match catch(|| scan()) {
                    Ok(scan) => scan,
                    Err(error) => {
                        let previous = last.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        BatteryScan {
                            readings: previous
                                .iter()
                                .map(|r| unavailable(r.device_id.as_deref(), &r.device_name, "残量を取得できませんでした。"))
                                .collect(),
                            diagnostic: error,
                        }
                    }
                };
                flag.store(true, AtomicOrdering::Release);
                let _ = sender.send(result);
            })
            .ok()?;
        self.pending = Some(done);
        Some(receiver)
    }
}

pub struct MouseBatteryService {
    providers: Mutex<Vec<ProviderSlot>>,
    wait: Duration,
    diagnostic: Mutex<String>,
}

impl MouseBatteryService {
    #[cfg(windows)]
    pub fn new() -> Self {
        let razer = Arc::new(crate::razer::RazerBatteryReader::new());
        let logitech = Arc::new(crate::logitech::LogitechBatteryReader::new());
        let xenics = Arc::new(crate::xenics::XenicsBatteryReader::new());
        let windows = Arc::new(crate::windows_battery::WindowsBatteryReader::new());
        let scanners: Vec<(&str, ScanFn)> = vec![
            ("Razer", Arc::new(move || razer.scan())),
            ("Logitech", Arc::new(move || logitech.scan())),
            ("Xenics", Arc::new(move || xenics.scan())),
            ("Windows", Arc::new(move || windows.scan())),
        ];
        Self::with_providers(Duration::from_millis(9000), scanners)
    }

    pub fn with_providers(wait: Duration, scanners: Vec<(&str, ScanFn)>) -> Self {
        MouseBatteryService {
            providers: Mutex::new(
                scanners
                    .into_iter()
                    .map(|(name, scan)| ProviderSlot {
                        name: name.to_string(),
                        scan,
                        pending: None,
                        last_devices: Arc::new(Mutex::new(Vec::new())),
                    })
                    .collect(),
            ),
            wait,
            diagnostic: Mutex::new("未取得".into()),
        }
    }

    pub fn scan(&self) -> BatteryScan {
        let mut providers = self.providers.lock().unwrap_or_else(|e| e.into_inner());
        let receivers: Vec<Option<Receiver<BatteryScan>>> = providers.iter_mut().map(|p| p.begin()).collect();
        let deadline = Instant::now();
        let mut readings = Vec::new();
        let mut log = String::new();
        for (provider, receiver) in providers.iter_mut().zip(receivers) {
            let remaining = self.wait.saturating_sub(deadline.elapsed());
            let result = receiver.and_then(|r| match worker::wait(&r, remaining) {
                Outcome::Done(scan) => Some(scan),
                _ => None,
            });
            let _ = write!(log, "[{}]\r\n", provider.name);
            match result {
                Some(result) => {
                    *provider.last_devices.lock().unwrap_or_else(|e| e.into_inner()) = result.readings.clone();
                    for mut reading in result.readings {
                        if reading.device_id.as_deref().is_none_or(str::is_empty) {
                            continue;
                        }
                        if reading.provider.is_empty() {
                            reading.provider = provider.name.clone();
                        }
                        if reading.percentage.is_some_and(|p| !(0..=100).contains(&p)) {
                            reading.percentage = None;
                            reading.detail = "残量の値が範囲外です。".into();
                        }
                        if !reading.connected {
                            reading.percentage = None;
                            reading.is_charging = None;
                        }
                        readings.push(reading);
                    }
                    let diagnostic = if result.diagnostic.is_empty() { "取得終了".to_string() } else { result.diagnostic };
                    let _ = write!(log, "{diagnostic}\r\n");
                }
                None => {
                    log.push_str("取得の制限時間を超えました。以前の残量は表示しません。\r\n");
                    for previous in provider.last_devices.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                        if previous.device_id.as_deref().is_some_and(|id| !id.is_empty()) {
                            readings.push(unavailable(
                                previous.device_id.as_deref(),
                                &previous.device_name,
                                "取得の制限時間を超えました。",
                            ));
                        }
                    }
                }
            }
            log.push_str("\r\n");
        }
        let scan = BatteryScan { readings: merge(readings), diagnostic: log };
        *self.diagnostic.lock().unwrap_or_else(|e| e.into_inner()) = scan.diagnostic.clone();
        scan
    }

    pub fn diagnose(&self) -> String {
        self.diagnostic.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn quality(reading: &BatteryReading) -> i32 {
    (if reading.connected { 100 } else { 0 })
        + (if reading.percentage.is_some() { 20 } else { 0 })
        + (if reading.battery_level_text.as_deref().is_some_and(|t| !t.is_empty()) { 5 } else { 0 })
        + (if !reading.is_approximate { 1 } else { 0 })
}

fn is_windows(reading: &BatteryReading) -> bool {
    reading.provider.eq_ignore_ascii_case("Windows")
        || reading.device_id.as_deref().is_some_and(|id| id.len() >= 8 && id[..8].eq_ignore_ascii_case("windows:"))
}

fn same_container(a: Option<&str>, b: Option<&str>) -> bool {
    match (non_empty_guid(a), non_empty_guid(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Highest quality first; the earliest wins a tie (LINQ OrderByDescending is stable).
fn best<'a>(items: impl Iterator<Item = &'a BatteryReading>) -> Option<&'a BatteryReading> {
    let mut best: Option<&BatteryReading> = None;
    for item in items {
        if best.is_none_or(|b| quality(item) > quality(b)) {
            best = Some(item);
        }
    }
    best
}

pub fn merge(readings: Vec<BatteryReading>) -> Vec<BatteryReading> {
    let mut groups: Vec<Vec<BatteryReading>> = Vec::new();
    for reading in readings {
        let Some(id) = reading.device_id.as_deref().filter(|id| !id.is_empty()) else { continue };
        match groups.iter_mut().find(|g| eq_ignore_case(g[0].device_id.as_deref().unwrap(), id)) {
            Some(group) => group.push(reading),
            None => groups.push(vec![reading]),
        }
    }
    let unique: Vec<BatteryReading> = groups.iter().map(|g| best(g.iter()).unwrap().clone()).collect();
    // A receiver's container can contain several different mice. Only eliminate duplicate
    // Windows-property records; never merge two HID++ child slots or two native devices.
    let mut result: Vec<BatteryReading> = unique
        .iter()
        .filter(|candidate| {
            !is_windows(candidate)
                || !unique.iter().any(|other| {
                    !is_windows(other)
                        && other.connected
                        && other.percentage.is_some()
                        && same_container(other.container_id.as_deref(), candidate.container_id.as_deref())
                })
        })
        .cloned()
        .collect();
    result.sort_by(|a, b| {
        a.device_name.to_lowercase().cmp(&b.device_name.to_lowercase()).then_with(|| a.connection.cmp(&b.connection)).then_with(|| {
            let a = a.device_id.as_deref().unwrap_or("").to_uppercase();
            let b = b.device_id.as_deref().unwrap_or("").to_uppercase();
            a.cmp(&b)
        })
    });
    result
}

pub fn select(
    readings: &[BatteryReading],
    preferred_id: Option<&str>,
    previous_id: Option<&str>,
    preferred_name: Option<&str>,
    preferred_container_id: Option<&str>,
) -> BatteryReading {
    if let Some(preferred_id) = preferred_id.filter(|p| !p.is_empty()) {
        let selected = readings.iter().find(|r| opt_eq_ignore_case(r.device_id.as_deref(), Some(preferred_id)));
        if let Some(selected) = selected {
            if selected.connected && selected.percentage.is_some() {
                return selected.clone();
            }
        }
        // Windows and a native provider can describe the same physical mouse using different IDs.
        let same_mouse = best(readings.iter().filter(|r| r.connected && same_container(r.container_id.as_deref(), preferred_container_id)));
        return same_mouse
            .or(selected)
            .cloned()
            .unwrap_or_else(|| unavailable(Some(preferred_id), preferred_name.unwrap_or(""), "選択したマウスが見つかりません。"));
    }
    if let Some(previous) =
        readings.iter().find(|r| opt_eq_ignore_case(r.device_id.as_deref(), previous_id) && r.connected && r.percentage.is_some())
    {
        return previous.clone();
    }
    let mut ordered: Vec<&BatteryReading> = readings.iter().collect();
    ordered.sort_by(|a, b| {
        quality(b).cmp(&quality(a)).then_with(|| {
            let rank = |r: &BatteryReading| if r.provider.eq_ignore_ascii_case("Razer") { 0 } else { 1 };
            rank(a).cmp(&rank(b))
        })
    });
    ordered.first().map(|r| (*r).clone()).unwrap_or_else(|| unavailable(None, "マウス", "残量を取得できるマウスが見つかりません。"))
}

pub fn unavailable(id: Option<&str>, name: &str, detail: &str) -> BatteryReading {
    BatteryReading {
        device_id: id.map(String::from),
        device_name: if name.is_empty() { "マウス".into() } else { name.into() },
        connected: false,
        detail: detail.into(),
        connection: "未接続 / 取得待ち".into(),
        ..Default::default()
    }
}

pub fn level_text(reading: Option<&BatteryReading>) -> String {
    let Some(reading) = reading else { return "確認中…".into() };
    if !reading.connected {
        return "取得できません".into();
    }
    if let Some(p) = reading.percentage {
        return format!("{}{}%", if reading.is_approximate { "約 " } else { "" }, p);
    }
    match reading.battery_level_text.as_deref() {
        Some(t) if !t.is_empty() => t.into(),
        _ => "取得できません".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn mouse(id: &str, provider: &str, percentage: Option<i32>, container: Option<&str>) -> BatteryReading {
        BatteryReading {
            device_id: Some(id.into()),
            device_name: id.into(),
            provider: provider.into(),
            connected: true,
            percentage,
            container_id: container.map(String::from),
            ..Default::default()
        }
    }

    fn id(r: &BatteryReading) -> &str {
        r.device_id.as_deref().unwrap_or("")
    }

    #[test]
    fn selection_and_merge() {
        let container = "3d0a6ad9-7c5d-4c26-b2c0-15a40ce74294";
        let mut razer = mouse("razer:a", "Razer", Some(53), Some(container));
        let mut logitech = mouse("logitech:b:1", "Logitech", Some(76), None);
        let devices = |l: &BatteryReading, r: &BatteryReading| vec![l.clone(), r.clone()];
        assert_eq!(id(&select(&devices(&logitech, &razer), Some("LOGITECH:B:1"), Some("razer:a"), Some(""), None)), "logitech:b:1");
        let missing = select(&devices(&logitech, &razer), Some("logitech:missing"), Some("razer:a"), Some("Saved Mouse"), None);
        assert!(!missing.connected && missing.percentage.is_none() && missing.device_name == "Saved Mouse");
        assert_eq!(id(&missing), "logitech:missing");
        assert_eq!(id(&select(&devices(&logitech, &razer), Some(""), Some("logitech:b:1"), Some(""), None)), "logitech:b:1");
        logitech.connected = false;
        assert_eq!(id(&select(&devices(&logitech, &razer), Some(""), Some("logitech:b:1"), Some(""), None)), "razer:a");
        assert_eq!(id(&select(&devices(&logitech, &razer), Some("logitech:b:1"), None, Some(""), None)), "logitech:b:1");
        logitech.connected = true;
        logitech.percentage = Some(0);
        assert_eq!(id(&select(&devices(&logitech, &razer), Some(""), Some("logitech:b:1"), Some(""), None)), "logitech:b:1");
        assert_eq!(level_text(Some(&logitech)), "0%");
        assert!(select(&[], Some(""), None, Some(""), None).percentage.is_none());

        let upper = format!("{{{}}}", container.to_uppercase());
        let mut windows = mouse("windows:a", "Windows", Some(45), Some(&upper));
        let merged = merge(vec![razer.clone(), windows.clone(), logitech.clone()]);
        assert!(merged.len() == 2 && !merged.iter().any(|r| id(r) == "windows:a"));
        assert_eq!(id(&select(&merged, Some("windows:a"), None, Some("windows:a"), windows.container_id.as_deref())), "razer:a");
        assert!(!select(&merged, Some("windows:a"), None, Some("windows:a"), Some("11111111-2222-3333-4444-555555555555")).connected);
        razer.percentage = None;
        let merged = merge(vec![razer.clone(), windows.clone()]);
        assert_eq!(merged.len(), 2);
        assert_eq!(id(&select(&merged, Some(""), None, Some(""), None)), "windows:a");
        assert_eq!(id(&select(&merged, Some("razer:a"), None, Some("razer:a"), Some(container))), "windows:a");
        razer.percentage = Some(53);
        windows.container_id = Some("bad-container".into());
        assert_eq!(merge(vec![razer.clone(), windows.clone()]).len(), 2);
        windows.container_id = Some("00000000-0000-0000-0000-000000000000".into());
        razer.container_id = windows.container_id.clone();
        assert_eq!(merge(vec![razer.clone(), windows.clone()]).len(), 2);
        let second = mouse("logitech:b:2", "Logitech", Some(12), Some(container));
        logitech.container_id = Some(container.into());
        assert_eq!(merge(vec![logitech.clone(), second]).len(), 2);
        let duplicate = mouse("LOGITECH:B:1", "Logitech", None, Some(container));
        let single = merge(vec![logitech.clone(), duplicate]);
        assert!(single.len() == 1 && single[0].percentage == Some(0));

        let mut coarse = mouse("logitech:c", "Logitech", None, None);
        coarse.battery_level_text = Some("残量: 高".into());
        assert_eq!(level_text(Some(&coarse)), "残量: 高");
        coarse.percentage = Some(68);
        coarse.is_approximate = true;
        assert_eq!(level_text(Some(&coarse)), "約 68%");
        coarse.connected = false;
        assert!(!level_text(Some(&coarse)).contains("68"));
        assert_eq!(level_text(None), "確認中…");
    }

    #[test]
    fn scan_failures() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let (finished_tx, finished) = std::sync::mpsc::channel::<()>();
        let finished_tx = Mutex::new(finished_tx);
        let c = calls.clone();
        let scan: ScanFn = Arc::new(move || {
            let call = c.fetch_add(1, AtomicOrdering::SeqCst) + 1;
            let reading = |p| BatteryScan { readings: vec![mouse("test:mouse", "Test", Some(p), None)], diagnostic: String::new() };
            match call {
                1 => reading(55),
                2 => {
                    let _ = gate.lock().unwrap().recv();
                    let _ = finished_tx.lock().unwrap().send(());
                    reading(54)
                }
                3 => panic!("Driver unavailable"),
                _ => reading(101),
            }
        });
        let service = MouseBatteryService::with_providers(Duration::from_millis(500), vec![("Test", scan)]);
        assert_eq!(service.scan().readings[0].percentage, Some(55));
        assert_eq!(service.scan().readings[0].percentage, None, "timed-out provider clears charge");
        let third = service.scan();
        assert!(third.readings[0].percentage.is_none() && calls.load(AtomicOrdering::SeqCst) == 2);
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let failed = service.scan();
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 3);
        assert_eq!(failed.readings.len(), 1);
        assert!(failed.readings[0].percentage.is_none());
        assert!(failed.diagnostic.contains("Driver unavailable"));
        assert!(service.scan().readings[0].percentage.is_none(), "out-of-range percentages are rejected");
    }
}
