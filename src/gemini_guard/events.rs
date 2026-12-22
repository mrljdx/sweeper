#![cfg_attr(test, allow(dead_code))]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_GUARD_EVENTS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardEventAction {
    PreemptPlaceholder,
    CleanAndLock,
    UnlockWhitelist,
    DaemonHealed,
}

impl GuardEventAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PreemptPlaceholder => "PreemptPlaceholder",
            Self::CleanAndLock => "CleanAndLock",
            Self::UnlockWhitelist => "UnlockWhitelist",
            Self::DaemonHealed => "DaemonHealed",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "PreemptPlaceholder" => Some(Self::PreemptPlaceholder),
            "CleanAndLock" => Some(Self::CleanAndLock),
            "UnlockWhitelist" => Some(Self::UnlockWhitelist),
            "DaemonHealed" => Some(Self::DaemonHealed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardEvent {
    pub timestamp: u64,
    pub slot: String,
    pub task_id: String,
    pub action: GuardEventAction,
    pub reclaimed_bytes: u64,
}

impl GuardEvent {
    pub fn now(
        slot: impl Into<String>,
        task_id: impl Into<String>,
        action: GuardEventAction,
        reclaimed_bytes: u64,
    ) -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            timestamp,
            slot: slot.into(),
            task_id: task_id.into(),
            action,
            reclaimed_bytes,
        }
    }

    pub fn to_json_line(&self) -> String {
        format!(
            "{{\"timestamp\":{},\"slot\":\"{}\",\"task_id\":\"{}\",\"action\":\"{}\",\"reclaimed_bytes\":{}}}",
            self.timestamp,
            json_escape(&self.slot),
            json_escape(&self.task_id),
            self.action.as_str(),
            self.reclaimed_bytes,
        )
    }

    pub fn from_json_line(line: &str) -> Option<Self> {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
            return None;
        }
        let timestamp = extract_u64(trimmed, "timestamp")?;
        let slot = extract_string(trimmed, "slot")?;
        let task_id = extract_string(trimmed, "task_id")?;
        let action_str = extract_string(trimmed, "action")?;
        let action = GuardEventAction::from_str(&action_str)?;
        let reclaimed_bytes = extract_u64(trimmed, "reclaimed_bytes").unwrap_or(0);
        Some(Self {
            timestamp,
            slot,
            task_id,
            action,
            reclaimed_bytes,
        })
    }
}

pub fn default_events_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("Sweeper").join("guard-events.jsonl"))
}

pub fn append_events_default(events: &[GuardEvent]) {
    if events.is_empty() {
        return;
    }
    if let Some(path) = default_events_path() {
        let _ = append_events_at(&path, events, MAX_GUARD_EVENTS);
    }
}

pub fn append_events_at(path: &Path, events: &[GuardEvent], max_events: usize) -> io::Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    {
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        for event in events {
            writeln!(file, "{}", event.to_json_line())?;
        }
        let _ = file.sync_all();
    }
    trim_events_if_needed(path, max_events)
}

fn trim_events_if_needed(path: &Path, max_events: usize) -> io::Result<()> {
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(());
    };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() <= max_events {
        return Ok(());
    }
    let keep_from = lines.len().saturating_sub(max_events);
    let kept = &lines[keep_from..];
    atomic_write_lines(path, kept)
}

fn atomic_write_lines(path: &Path, lines: &[&str]) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(".guard-events-{}-{seq}.tmp", std::process::id()));
        match File::create_new(&temp) {
            Ok(f) => break (temp, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let res = (|| {
        for line in lines {
            writeln!(file, "{line}")?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(temp);
    }
    res
}

/// Loads events in newest-first order.
pub fn load_events_default() -> Vec<GuardEvent> {
    default_events_path()
        .map(|p| load_events_at(&p))
        .unwrap_or_default()
}

pub fn load_events_at(path: &Path) -> Vec<GuardEvent> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut events: Vec<GuardEvent> = text
        .lines()
        .filter_map(GuardEvent::from_json_line)
        .collect();
    events.reverse();
    events
}

pub fn clear_events_default() -> io::Result<()> {
    let Some(path) = default_events_path() else {
        return Ok(());
    };
    if path.exists() {
        atomic_write_lines(&path, &[])?;
    }
    Ok(())
}

pub fn summarize_events(events: &[GuardEvent]) -> (u64, usize) {
    let mut reclaimed = 0u64;
    let mut intercepts = 0usize;
    for ev in events {
        if matches!(
            ev.action,
            GuardEventAction::PreemptPlaceholder | GuardEventAction::CleanAndLock
        ) {
            intercepts += 1;
            reclaimed = reclaimed.saturating_add(ev.reclaimed_bytes);
        }
    }
    (reclaimed, intercepts)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn extract_u64(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn extract_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    let mut chars = rest.chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                let esc = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonl_round_trip_and_rotation_trim() {
        let path = std::env::temp_dir().join(format!(
            "sweeper-guard-events-test-{}.jsonl",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        let batch: Vec<GuardEvent> = (0..12)
            .map(|i| GuardEvent {
                timestamp: 1_700_000_000 + i,
                slot: if i % 2 == 0 {
                    "user1".to_owned()
                } else {
                    "legacy".to_owned()
                },
                task_id: format!("c_{i:016x}"),
                action: if i % 3 == 0 {
                    GuardEventAction::CleanAndLock
                } else {
                    GuardEventAction::PreemptPlaceholder
                },
                reclaimed_bytes: if i % 3 == 0 { 1024 * (i + 1) } else { 0 },
            })
            .collect();

        append_events_at(&path, &batch, 5).unwrap();
        let loaded = load_events_at(&path);
        assert_eq!(loaded.len(), 5, "should trim to max_events=5");
        // Newest-first order: timestamps 11, 10, 9, 8, 7
        assert_eq!(loaded[0].timestamp, 1_700_000_011);
        assert_eq!(loaded[4].timestamp, 1_700_000_007);

        let (reclaimed, count) = summarize_events(&loaded);
        assert_eq!(count, 5);
        assert_eq!(reclaimed, 1024 * 10); // only index 9 has CleanAndLock

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn skips_malformed_lines_gracefully() {
        let path = std::env::temp_dir().join(format!(
            "sweeper-guard-events-corrupt-{}.jsonl",
            std::process::id()
        ));
        let valid = GuardEvent {
            timestamp: 1_700_000_042,
            slot: "user1".to_owned(),
            task_id: "c_4dcc7de9350576a7".to_owned(),
            action: GuardEventAction::UnlockWhitelist,
            reclaimed_bytes: 0,
        };
        fs::write(
            &path,
            format!("not json\n{}\n{{\"broken\":true}}\n", valid.to_json_line()),
        )
        .unwrap();
        let loaded = load_events_at(&path);
        assert_eq!(loaded, vec![valid]);
        let _ = fs::remove_file(&path);
    }
}
