//! A small local log of battery levels so the popup can chart the last day or week.
//! Each line is "UTC time<TAB>percent<TAB>charging (1/0/empty)<TAB>device key".
//! The format is unchanged from the C# version, so existing history.tsv files keep working.

use crate::model::BatteryReading;
use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Timelike, Utc};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

pub fn retention() -> Duration {
    Duration::days(8)
}
pub fn heartbeat() -> Duration {
    Duration::minutes(10)
}
/// A longer silence means the app, PC, or mouse was off, so the chart breaks the line.
pub fn gap_limit() -> Duration {
    Duration::minutes(25)
}
const TIME_FORMAT: &str = "%Y-%m-%dT%H:%M:%SZ";
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct BatterySample {
    pub utc: DateTime<Utc>,
    pub percent: i32,
    pub charging: Option<bool>,
}

/// Receives write and load failures (the app log by default).
pub type ErrorReporter = Box<dyn Fn(&str) + Send>;

pub struct BatteryHistory {
    /// Keys are compared case-insensitively; the map key is lower-case, the value keeps the original.
    series: HashMap<String, (String, Vec<BatterySample>)>,
    path: Option<PathBuf>,
    last_compact: DateTime<Utc>,
    reported_write_failure: bool,
    /// When the log could not be read at startup, never rewrite it: that would drop the unread lines.
    append_only: bool,
    pub report_error: ErrorReporter,
}

pub fn default_path() -> PathBuf {
    crate::settings::data_directory().join("history.tsv")
}

fn clean(value: &str) -> String {
    value.replace(['\t', '\r', '\n'], " ").trim().to_string()
}

/// A stable key across USB ports and reconnections: the HID path changes, the product name does not.
pub fn key_for(reading: Option<&BatteryReading>) -> Option<String> {
    let reading = reading?;
    if reading.device_name.trim().is_empty() {
        return None;
    }
    Some(format!("{}|{}", clean(&reading.provider), clean(&reading.device_name)))
}

pub fn parse(line: &str) -> Option<(String, BatterySample)> {
    if line.is_empty() {
        return None;
    }
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() != 4 || parts[3].trim().is_empty() {
        return None;
    }
    let utc = NaiveDateTime::parse_from_str(parts[0], TIME_FORMAT).ok()?;
    if parts[0].len() != 20 {
        return None;
    }
    if parts[1].is_empty() || !parts[1].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let percent: i32 = parts[1].parse().ok()?;
    if !(0..=100).contains(&percent) {
        return None;
    }
    let charging = match parts[2] {
        "1" => Some(true),
        "0" => Some(false),
        "" => None,
        _ => return None,
    };
    Some((parts[3].to_string(), BatterySample { utc: Utc.from_utc_datetime(&utc), percent, charging }))
}

fn format(key: &str, sample: &BatterySample) -> String {
    format!(
        "{}\t{}\t{}\t{}",
        sample.utc.format(TIME_FORMAT),
        sample.percent,
        match sample.charging {
            Some(true) => "1",
            Some(false) => "0",
            None => "",
        },
        key
    )
}

fn trim_to_second(utc: DateTime<Utc>) -> DateTime<Utc> {
    utc.with_nanosecond(0).unwrap_or(utc)
}

impl BatteryHistory {
    pub fn new(path: Option<PathBuf>) -> Self {
        BatteryHistory {
            series: HashMap::new(),
            path,
            last_compact: Utc::now(),
            reported_write_failure: false,
            append_only: false,
            report_error: Box::new(crate::applog::write),
        }
    }

    pub fn load(path: Option<PathBuf>, now: DateTime<Utc>, report_error: Option<ErrorReporter>) -> Self {
        let mut history = BatteryHistory::new(path.clone());
        if let Some(report) = report_error {
            history.report_error = report;
        }
        history.last_compact = now;
        let Some(path) = path else { return history };
        let mut dirty = false;
        let lines = (|| -> std::io::Result<Option<Vec<String>>> {
            let metadata = match fs::metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e),
            };
            if metadata.len() > MAX_FILE_BYTES {
                // Keep the newest part of an oversized log instead of discarding all of it.
                dirty = true;
                return read_tail(&path, MAX_FILE_BYTES * 3 / 4).map(Some);
            }
            let mut bytes = Vec::new();
            fs::File::open(&path)?.read_to_end(&mut bytes)?;
            let text = String::from_utf8_lossy(&bytes);
            let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
            Ok(Some(text.lines().map(|l| l.trim_end_matches('\r').to_string()).collect()))
        })();
        match lines {
            Ok(None) => return history,
            Ok(Some(lines)) => {
                for line in lines {
                    match parse(&line) {
                        Some((key, sample)) if now - sample.utc <= retention() => history.insert(&key, sample),
                        _ => dirty = true,
                    }
                }
            }
            Err(error) => {
                history.append_only = true;
                (history.report_error)(&format!("history: {error}"));
                return history;
            }
        }
        if dirty {
            history.rewrite();
        }
        history
    }

    /// A disconnected mouse is reported without its provider; use the most recent log with its product name.
    pub fn resolve_key(&self, reading: Option<&BatteryReading>) -> Option<String> {
        let key = key_for(reading)?;
        let reading = reading.unwrap();
        if reading.connected || self.series.contains_key(&key.to_lowercase()) {
            return Some(self.canonical(&key));
        }
        let suffix = format!("|{}", clean(&reading.device_name)).to_lowercase();
        let mut best: Option<(&String, DateTime<Utc>)> = None;
        for (lower, (original, samples)) in &self.series {
            let Some(last) = samples.last() else { continue };
            if !lower.ends_with(&suffix) {
                continue;
            }
            if best.as_ref().is_none_or(|(_, newest)| last.utc > *newest) {
                best = Some((original, last.utc));
            }
        }
        Some(best.map(|(k, _)| k.clone()).unwrap_or(key))
    }

    fn canonical(&self, key: &str) -> String {
        self.series.get(&key.to_lowercase()).map(|(k, _)| k.clone()).unwrap_or_else(|| key.to_string())
    }

    /// Records every mouse from one scan; two mice with the same product name keep the first reading only.
    pub fn record_scan(&mut self, readings: &[BatteryReading], now: DateTime<Utc>) -> usize {
        let mut seen = HashSet::new();
        let mut recorded = 0;
        for reading in readings {
            let Some(key) = key_for(Some(reading)) else { continue };
            if !reading.connected || reading.percentage.is_none() || !seen.insert(key.to_lowercase()) {
                continue;
            }
            if self.record(Some(reading), now) {
                recorded += 1;
            }
        }
        recorded
    }

    /// Records changes immediately and unchanged levels at most every heartbeat.
    /// Voltage estimates jitter by 1%, so for those a 1% move also waits for the heartbeat.
    pub fn record(&mut self, reading: Option<&BatteryReading>, now: DateTime<Utc>) -> bool {
        let Some(reading) = reading else { return false };
        if !reading.connected {
            return false;
        }
        let Some(percent) = reading.percentage else { return false };
        if !(0..=100).contains(&percent) {
            return false;
        }
        let Some(key) = key_for(Some(reading)) else { return false };
        let sample = BatterySample { utc: trim_to_second(now), percent, charging: reading.is_charging };
        if let Some((_, samples)) = self.series.get(&key.to_lowercase()) {
            // Compare with the sample just before this time: the last one, unless the clock moved back.
            if let Some(previous) = samples.iter().rev().find(|s| s.utc <= sample.utc) {
                if sample.utc - previous.utc < heartbeat()
                    && previous.charging == sample.charging
                    && (previous.percent == percent || (reading.is_approximate && (previous.percent - percent).abs() <= 1))
                {
                    return false;
                }
            }
        }
        let key = self.canonical(&key);
        let line = format(&key, &sample);
        self.insert(&key, sample);
        if !self.append_only && now - self.last_compact > Duration::days(1) {
            self.last_compact = now;
            self.prune(now);
            self.rewrite();
        } else {
            self.append(&(line + "\r\n"));
        }
        true
    }

    pub fn query(&self, key: Option<&str>, from: DateTime<Utc>, to: DateTime<Utc>) -> Vec<BatterySample> {
        let Some((_, samples)) = key.and_then(|k| self.series.get(&k.to_lowercase())) else { return Vec::new() };
        let mut result = Vec::new();
        let mut before = None;
        for sample in samples {
            if sample.utc < from {
                before = Some(sample);
                continue;
            }
            if sample.utc > to {
                break;
            }
            result.push(sample.clone());
        }
        // Carry the line in from the left edge when the previous sample is close enough to connect.
        if let Some(before) = before {
            let edge = result.first().map(|s| s.utc).unwrap_or(to);
            if edge - before.utc <= gap_limit() {
                result.insert(0, before.clone());
            }
        }
        result
    }

    #[cfg(test)]
    pub fn count(&self, key: Option<&str>) -> usize {
        key.and_then(|k| self.series.get(&k.to_lowercase())).map(|(_, s)| s.len()).unwrap_or(0)
    }

    fn insert(&mut self, key: &str, sample: BatterySample) {
        let entry = self.series.entry(key.to_lowercase()).or_insert_with(|| (key.to_string(), Vec::new()));
        // The clock can move backwards (manual change, time sync); keep the list ordered.
        let samples = &mut entry.1;
        let mut index = samples.len();
        while index > 0 && samples[index - 1].utc > sample.utc {
            index -= 1;
        }
        samples.insert(index, sample);
    }

    fn prune(&mut self, now: DateTime<Utc>) {
        for (_, samples) in self.series.values_mut() {
            samples.retain(|s| now - s.utc <= retention());
        }
        self.series.retain(|_, (_, samples)| !samples.is_empty());
    }

    fn append(&mut self, text: &str) {
        let Some(path) = self.path.clone() else { return };
        let result = (|| -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            OpenOptions::new().create(true).append(true).open(&path)?.write_all(text.as_bytes())
        })();
        if let Err(error) = result {
            self.report_write_failure(&error.to_string());
        }
    }

    fn rewrite(&mut self) {
        let Some(path) = self.path.clone() else { return };
        let temporary = PathBuf::from(format!("{}.tmp", path.to_string_lossy()));
        let mut text = String::new();
        for (key, samples) in self.series.values() {
            for sample in samples {
                text.push_str(&format(key, sample));
                text.push_str("\r\n");
            }
        }
        let result = (|| -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&temporary, text.as_bytes())?;
            fs::rename(&temporary, &path)
        })();
        if let Err(error) = result {
            self.report_write_failure(&error.to_string());
            let _ = fs::remove_file(&temporary);
        }
    }

    fn report_write_failure(&mut self, message: &str) {
        // History is optional; log the first failure instead of every poll.
        if self.reported_write_failure {
            return;
        }
        self.reported_write_failure = true;
        (self.report_error)(&format!("history: {message}"));
    }
}

fn read_tail(path: &PathBuf, bytes: u64) -> std::io::Result<Vec<String>> {
    let mut file = fs::File::open(path)?;
    file.seek(SeekFrom::End(-(bytes as i64)))?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)?;
    let text = String::from_utf8_lossy(&buffer);
    // The first line is usually cut in the middle.
    Ok(text.lines().skip(1).map(|l| l.trim_end_matches('\r').to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn start() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 8, 3, 0, 0).unwrap()
    }

    fn reading(percent: Option<i32>, charging: Option<bool>) -> BatteryReading {
        named(percent, charging, "Razer Viper V3 Pro", "Razer")
    }

    fn named(percent: Option<i32>, charging: Option<bool>, name: &str, provider: &str) -> BatteryReading {
        BatteryReading {
            connected: percent.is_some(),
            percentage: percent,
            is_charging: charging,
            device_name: name.into(),
            provider: provider.into(),
            device_id: Some("razer:test".into()),
            ..Default::default()
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "MouseBatteryHistoryTest-{name}-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir.join("history.tsv")
    }

    fn quiet() -> Option<ErrorReporter> {
        Some(Box::new(|_| {}))
    }

    #[test]
    fn deduplication() {
        let mut h = BatteryHistory::load(None, start(), quiet());
        let key = key_for(Some(&reading(Some(1), None)));
        let m = |n| start() + Duration::minutes(n);
        assert!(h.record(Some(&reading(Some(80), Some(false))), start()));
        assert!(!h.record(Some(&reading(Some(80), Some(false))), m(1)));
        assert!(!h.record(Some(&reading(Some(80), Some(false))), m(9)));
        assert!(h.record(Some(&reading(Some(80), Some(false))), m(10)));
        assert!(h.record(Some(&reading(Some(79), Some(false))), m(11)));
        assert!(h.record(Some(&reading(Some(79), Some(true))), m(12)));
        assert!(h.record(Some(&reading(Some(79), None)), m(13)));
        assert!(!h.record(Some(&reading(None, None)), m(14)));
        let mut coarse = reading(None, None);
        coarse.connected = true;
        coarse.battery_level_text = Some("残量良好".into());
        assert!(!h.record(Some(&coarse), m(15)));
        assert!(!h.record(Some(&reading(Some(101), Some(false))), m(16)));
        assert!(!h.record(None, m(17)));
        assert_eq!(h.count(key.as_deref()), 5);
        assert!(h.record(Some(&reading(Some(60), Some(false))), m(5)));
        let all = h.query(key.as_deref(), start() - Duration::days(1), start() + Duration::days(1));
        assert!(all.windows(2).all(|w| w[0].utc <= w[1].utc));
        assert_eq!(all[0].utc, start());
    }

    #[test]
    fn query_window() {
        let mut h = BatteryHistory::load(None, start(), quiet());
        let key = key_for(Some(&reading(Some(90), Some(false))));
        let m = |n| start() + Duration::minutes(n);
        h.record(Some(&reading(Some(90), Some(false))), start());
        h.record(Some(&reading(Some(89), Some(false))), m(20));
        h.record(Some(&reading(Some(88), Some(false))), m(35));
        h.record(Some(&reading(Some(70), Some(false))), start() + Duration::hours(5));
        let window = h.query(key.as_deref(), m(30), start() + Duration::hours(6));
        assert_eq!(window.len(), 3);
        assert_eq!(window[0].percent, 89, "a sample just before the window carries the line in");
        let window = h.query(key.as_deref(), start() + Duration::hours(1), start() + Duration::hours(6));
        assert_eq!(window.len(), 1);
        assert_eq!(window[0].percent, 70, "a sample long before the window is not connected");
        assert!(h.query(key.as_deref(), start() + Duration::hours(6), start() + Duration::hours(7)).is_empty());
        assert!(h.query(Some("Razer|Unknown"), start(), start() + Duration::days(1)).is_empty());
        assert!(h.query(None, start(), start() + Duration::days(1)).is_empty());
    }

    #[test]
    fn keys() {
        assert_eq!(key_for(Some(&named(Some(50), None, "Name\twith\r\nbreaks", "Razer"))).as_deref(), Some("Razer|Name with  breaks"));
        assert!(key_for(Some(&named(Some(50), None, " ", "Razer"))).is_none());
        assert_ne!(
            key_for(Some(&named(Some(50), None, "MX Master 3S", "Logitech"))),
            key_for(Some(&named(Some(50), None, "MX Master 3S", "Windows")))
        );
        let mut h = BatteryHistory::load(None, start(), quiet());
        h.record(Some(&reading(Some(64), Some(false))), start());
        let mut offline = reading(None, None);
        offline.provider = String::new();
        assert_eq!(h.resolve_key(Some(&offline)).as_deref(), Some("Razer|Razer Viper V3 Pro"));
        assert_eq!(
            h.resolve_key(Some(&named(Some(64), Some(false), "Razer Viper V3 Pro", "Windows"))).as_deref(),
            Some("Windows|Razer Viper V3 Pro")
        );
    }

    #[test]
    fn persistence() {
        let path = temp_path("persist");
        let mut h = BatteryHistory::load(Some(path.clone()), start(), quiet());
        assert!(!path.exists());
        h.record(Some(&reading(Some(100), Some(true))), start());
        h.record(Some(&reading(Some(99), Some(false))), start() + Duration::minutes(30));
        h.record(Some(&named(Some(40), None, "MX Master 3S", "Logitech")), start());
        assert!(path.exists());
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes[0], b'2', "no byte order mark");
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("2026-11-08T03:00:00Z\t100\t1\tRazer|Razer Viper V3 Pro"));
        let mut loaded = BatteryHistory::load(Some(path.clone()), start() + Duration::hours(1), quiet());
        let razer = loaded.query(Some("Razer|Razer Viper V3 Pro"), start() - Duration::hours(1), start() + Duration::hours(1));
        assert_eq!(razer.len(), 2);
        assert_eq!((razer[0].percent, razer[0].charging, razer[1].charging), (100, Some(true), Some(false)));
        assert_eq!(loaded.count(Some("Logitech|MX Master 3S")), 1);
        assert!(!loaded.record(Some(&reading(Some(99), Some(false))), start() + Duration::minutes(35)));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn compaction_and_retention() {
        let path = temp_path("compact");
        let now = start();
        let old = now - Duration::days(9);
        let lines = [
            format!("{}\t55\t0\tRazer|Razer Viper V3 Pro", (now - Duration::hours(2)).format(TIME_FORMAT)),
            "garbage".to_string(),
            format!("{}\t48\t\tRazer|Razer Viper V3 Pro", (now - Duration::hours(1)).format(TIME_FORMAT)),
            format!("{}\t30\t0\tRazer|Razer Viper V3 Pro", old.format(TIME_FORMAT)),
            format!("{}\t130\t0\tRazer|Razer Viper V3 Pro", now.format(TIME_FORMAT)),
        ];
        fs::write(&path, lines.join("\r\n")).unwrap();
        let h = BatteryHistory::load(Some(path.clone()), now, quiet());
        let samples = h.query(Some("Razer|Razer Viper V3 Pro"), now - Duration::days(10), now);
        assert_eq!(samples.len(), 2);
        assert_eq!((samples[0].percent, samples[1].percent, samples[1].charging), (55, 48, None));
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
        assert!(!PathBuf::from(format!("{}.tmp", path.to_string_lossy())).exists());

        let mut h = BatteryHistory::load(Some(path.clone()), now, quiet());
        for day in 0..12 {
            let t = now + Duration::days(day) + Duration::hours(1);
            h.record(Some(&reading(Some(90 - day as i32), Some(false))), t);
        }
        let end = now + Duration::days(12);
        let samples = h.query(Some("Razer|Razer Viper V3 Pro"), end - Duration::days(30), end);
        assert!(samples.iter().all(|s| end - s.utc <= retention() + Duration::days(1)));
        assert!(fs::read_to_string(&path).unwrap().lines().count() <= 10);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn write_failures_are_reported_once() {
        let dir = temp_path("fail");
        let blocked = dir.parent().unwrap().join("blocked");
        fs::create_dir_all(&blocked).unwrap();
        let reported = Arc::new(AtomicUsize::new(0));
        let r = reported.clone();
        let mut h = BatteryHistory::load(Some(blocked.clone()), start(), quiet());
        h.report_error = Box::new(move |_| {
            r.fetch_add(1, Ordering::SeqCst);
        });
        assert!(h.record(Some(&reading(Some(70), Some(false))), start()));
        assert_eq!(h.count(Some("Razer|Razer Viper V3 Pro")), 1);
        h.record(Some(&reading(Some(69), Some(false))), start() + Duration::minutes(1));
        h.record(Some(&reading(Some(68), Some(false))), start() + Duration::minutes(2));
        assert_eq!(reported.load(Ordering::SeqCst), 1);
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn clock_rollback_and_estimates() {
        let mut h = BatteryHistory::load(None, start(), quiet());
        h.record(Some(&reading(Some(70), Some(false))), start() + Duration::minutes(30));
        let mut recorded = 0;
        for minute in 0..5 {
            if h.record(Some(&reading(Some(70), Some(false))), start() + Duration::minutes(minute)) {
                recorded += 1;
            }
        }
        assert_eq!(recorded, 1);

        let mut h = BatteryHistory::load(None, start(), quiet());
        let mut estimate = named(Some(50), Some(false), "MX Anywhere 3", "Logitech");
        estimate.is_approximate = true;
        let key = key_for(Some(&estimate));
        let mut recorded = 0;
        for (i, p) in [50, 51, 50, 49, 50, 51].iter().enumerate() {
            estimate.percentage = Some(*p);
            if h.record(Some(&estimate), start() + Duration::minutes(i as i64)) {
                recorded += 1;
            }
        }
        assert_eq!(recorded, 1);
        estimate.percentage = Some(47);
        assert!(h.record(Some(&estimate), start() + Duration::minutes(8)));
        estimate.percentage = Some(48);
        assert!(h.record(Some(&estimate), start() + Duration::minutes(20)));
        assert_eq!(h.count(key.as_deref()), 3);
        let mut exact = named(Some(50), Some(false), "Exact", "Logitech");
        assert!(h.record(Some(&exact), start()));
        exact.percentage = Some(49);
        assert!(h.record(Some(&exact), start() + Duration::minutes(1)));
    }

    #[test]
    fn scans() {
        let mut h = BatteryHistory::load(None, start(), quiet());
        let scan = vec![
            named(Some(80), Some(false), "MX Master 3S", "Logitech"),
            named(Some(20), Some(false), "MX Master 3S", "Logitech"),
            reading(Some(64), Some(false)),
        ];
        assert_eq!(h.record_scan(&scan, start()), 2);
        assert_eq!(h.record_scan(&scan, start() + Duration::minutes(1)), 0);
        let logitech = h.query(Some("Logitech|MX Master 3S"), start() - Duration::hours(1), start() + Duration::hours(1));
        assert!(logitech.len() == 1 && logitech[0].percent == 80);
        assert_eq!(h.record_scan(&[], start()), 0);
    }

    #[test]
    fn oversized_log_keeps_newest() {
        let path = temp_path("oversized");
        let now = start();
        let mut text = String::new();
        let mut count = 0;
        let mut t = now - Duration::days(7);
        while (text.len() as u64) < MAX_FILE_BYTES + 200_000 {
            text.push_str(&format!("{}\t50\t0\tRazer|Razer Viper V3 Pro {}\r\n", t.format(TIME_FORMAT), "x".repeat(40)));
            t += Duration::seconds(5);
            count += 1;
        }
        fs::write(&path, &text).unwrap();
        let h = BatteryHistory::load(Some(path.clone()), t, quiet());
        let key = format!("Razer|Razer Viper V3 Pro {}", "x".repeat(40));
        let kept = h.count(Some(&key));
        assert!(kept > count / 2, "kept {kept} of {count}");
        assert!(!h.query(Some(&key), t - Duration::days(1), t).is_empty());
        assert!(fs::metadata(&path).unwrap().len() <= MAX_FILE_BYTES);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
