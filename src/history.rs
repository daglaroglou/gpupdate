use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config;
use crate::updater::{GpuStatus, UpdateStatus};

/// A single recorded check, download, install, or self-update event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryEvent {
    pub timestamp: u64,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_version: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl HistoryEvent {
    pub fn now(action: impl Into<String>, status: impl Into<String>) -> Self {
        Self {
            timestamp: now_unix(),
            action: action.into(),
            gpu: None,
            vendor: None,
            from_version: None,
            to_version: None,
            status: status.into(),
            details: None,
        }
    }

    pub fn with_gpu(mut self, name: impl Into<String>, vendor: impl Into<String>) -> Self {
        self.gpu = Some(name.into());
        self.vendor = Some(vendor.into());
        self
    }

    pub fn with_versions(mut self, from: Option<String>, to: Option<String>) -> Self {
        self.from_version = from.filter(|v| !v.trim().is_empty());
        self.to_version = to.filter(|v| !v.trim().is_empty());
        self
    }

    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        let details = details.into();
        if !details.trim().is_empty() {
            self.details = Some(details);
        }
        self
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Append an event to the history file at `path`, creating parent directories.
pub fn append_to(path: &Path, event: &HistoryEvent) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let line = serde_json::to_string(event).map_err(std::io::Error::other)?;
    writeln!(file, "{line}")
}

/// Best-effort recording of an event in the default history file.
pub fn record(event: HistoryEvent) {
    let path = config::history_path();
    let _ = append_to(&path, &event);
}

pub fn parse_events(content: &str) -> Vec<HistoryEvent> {
    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<HistoryEvent>(line).ok())
        .collect()
}

/// Read all events, returning the newest `limit` events with the newest first.
pub fn read_recent_from(path: &Path, limit: usize) -> Vec<HistoryEvent> {
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut events = parse_events(&content);
    events.reverse();
    if limit > 0 {
        events.truncate(limit);
    }
    events
}

pub fn read_recent(limit: usize) -> Vec<HistoryEvent> {
    read_recent_from(&config::history_path(), limit)
}

pub fn last_install_for(gpu_name: &str) -> Option<HistoryEvent> {
    read_recent(200).into_iter().find(|event| {
        event.action == "install"
            && event.gpu.as_deref() == Some(gpu_name)
            && matches!(
                event.status.as_str(),
                "installed" | "launched" | "completed"
            )
    })
}

pub fn status_label(status: UpdateStatus) -> &'static str {
    match status {
        UpdateStatus::UpToDate => "up_to_date",
        UpdateStatus::UpdateAvailable => "update_available",
        UpdateStatus::Unsupported => "unsupported",
        UpdateStatus::Error => "error",
        UpdateStatus::Unknown => "unknown",
    }
}

/// Record the per-GPU results of a driver check.
pub fn record_check_statuses(statuses: &[GpuStatus]) {
    for status in statuses {
        let event = HistoryEvent::now("check", status_label(status.status))
            .with_gpu(status.gpu.name.clone(), status.gpu.vendor.label())
            .with_versions(
                Some(status.installed_version.clone()),
                status.latest_version().map(str::to_string),
            )
            .with_details(status.message.clone().unwrap_or_else(|| "-".to_string()));
        record(event);
    }
}

/// Convert a Unix timestamp into `YYYY-MM-DD HH:MM:SS UTC`.
pub fn format_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let seconds_of_day = secs % 86_400;
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_history(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "gpupdate-history-test-{label}-{}-{nanos}.jsonl",
            std::process::id()
        ))
    }

    #[test]
    fn appends_and_reads_recent_events() {
        let path = temp_history("recent");
        let first = HistoryEvent::now("check", "update_available")
            .with_gpu("RTX 3060", "NVIDIA")
            .with_versions(Some("621.47".into()), Some("700.00".into()));
        let second = HistoryEvent::now("install", "installed").with_gpu("RTX 3060", "NVIDIA");
        append_to(&path, &first).unwrap();
        append_to(&path, &second).unwrap();

        let recent = read_recent_from(&path, 10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0], second);
        assert_eq!(recent[1], first);
        assert_eq!(read_recent_from(&path, 1).len(), 1);
        assert!(last_install_for("nonexistent").is_none());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn ignores_malformed_lines() {
        let events = parse_events(
            "not json\n{}\n{\"timestamp\":1,\"action\":\"check\",\"status\":\"ok\"}\n",
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "check");
    }

    #[test]
    fn formats_timestamps_as_utc() {
        assert_eq!(format_timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_timestamp(86_400 + 3_661), "1970-01-02 01:01:01 UTC");
        assert_eq!(format_timestamp(1_798_502_400), "2026-12-29 00:00:00 UTC");
    }
}
