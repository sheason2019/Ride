//! Persistent NDJSON resource telemetry log on Central (`<home>/logs/resource.log`).
//!
//! Samples are written every 5 seconds from Central itself and from connected
//! Peer machines (including Tauri WebView and Ratatui shell totals alongside
//! per-module WASM stats). Compaction retains only the most recent 2 hours per
//! machine so agents can diagnose performance issues without unbounded disk growth.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{SecondsFormat, TimeZone, Utc};
use serde::{Deserialize, Serialize};

use super::process_stats::ProcessResourceStats;
use super::telemetry::{ModuleResourceStats, NodeResourceSnapshot, now_unix_ms};
use crate::foundation::NodeRole;

/// Sampling interval for periodic resource persistence.
pub const RESOURCE_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// Per-machine rolling retention window (2 hours in milliseconds).
pub const RESOURCE_LOG_RETENTION_MS: u64 = 2 * 60 * 60 * 1_000;

/// Compact after every N appends to keep the log strictly bounded without
/// rewriting on every 5-second tick.
const COMPACT_EVERY_WRITES: usize = 24;

/// Hard per-(machine, role, shell) entry cap (2h @ 5s = 1440, plus slack).
const MAX_ENTRIES_PER_SERIES: usize = 1_500;

/// Maximum distinct machines kept simultaneously.
const MAX_MACHINES: usize = 128;

const MAX_LABEL_LEN: usize = 64;
const MAX_MODULES_PER_ENTRY: usize = 256;

/// Additional resource totals from attached Shell helper processes
/// (such as Tauri's WebView renderer / GPU / network processes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShellProcessOverlay {
    pub memory_bytes: u64,
    pub cpu_time_us: u64,
    pub process_count: u32,
}

/// One NDJSON line persisted in Central's `<home>/logs/resource.log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLogEntry {
    /// RFC 3339 UTC timestamp (`"2026-12-29T05:25:00Z"`).
    pub ts: String,
    /// Unix epoch timestamp in milliseconds.
    pub ts_ms: u64,
    /// Stable machine identifier (cached `host_machine_code()` or hostname fallback).
    pub machine: String,
    /// Optional human-readable hostname.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Node role (`central` or `peer`).
    pub role: NodeRole,
    /// Shell flavor (`"central"`, `"tauri"`, `"ratatui"`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// OS host/shell process totals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessResourceStats>,
    /// Per-module WASM resource breakdown.
    #[serde(default)]
    pub modules: Vec<ModuleResourceStats>,
}

impl ResourceLogEntry {
    /// Builds a log entry from a local node snapshot using this machine's identity.
    pub fn from_snapshot(snapshot: NodeResourceSnapshot, shell: Option<String>) -> Self {
        let ts_ms = if snapshot.captured_at_ms > 0 {
            snapshot.captured_at_ms
        } else {
            now_unix_ms()
        };
        let hostname = crate::host::host_machine_name();
        let code = crate::host::host_machine_code();
        let machine = if !code.is_empty() {
            code
        } else {
            hostname
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".to_string())
        };
        Self {
            ts: format_ts_rfc3339(ts_ms),
            ts_ms,
            machine,
            hostname,
            role: snapshot.role,
            shell,
            process: snapshot.process,
            modules: snapshot.modules,
        }
        .sanitized()
    }

    pub(crate) fn sanitized(mut self) -> Self {
        if self.ts_ms == 0 {
            self.ts_ms = now_unix_ms();
        }
        if self.ts.trim().is_empty() {
            self.ts = format_ts_rfc3339(self.ts_ms);
        }
        self.machine = clamp_label(&self.machine, "unknown");
        self.hostname = self
            .hostname
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clamp_label(s, ""));
        self.shell = self
            .shell
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clamp_label(s, ""));
        if self.modules.len() > MAX_MODULES_PER_ENTRY {
            self.modules.truncate(MAX_MODULES_PER_ENTRY);
        }
        self
    }
}

fn clamp_label(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LABEL_LEN)
        .collect();
    if clean.is_empty() {
        fallback.to_string()
    } else {
        clean
    }
}

pub(crate) fn format_ts_rfc3339(ts_ms: u64) -> String {
    let ms = i64::try_from(ts_ms).unwrap_or(0);
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Secs, true))
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string())
}

#[derive(Deserialize)]
struct LineHeader {
    ts_ms: u64,
    machine: String,
    #[serde(default)]
    role: NodeRole,
    #[serde(default)]
    shell: Option<String>,
}

struct LogState {
    initialized: bool,
    writes_since_compact: usize,
}

/// Thread-safe Central-side append/compaction store for `<home>/logs/resource.log`.
pub struct ResourceLogStore {
    path: PathBuf,
    retention_ms: u64,
    compact_every: usize,
    state: Mutex<LogState>,
}

impl ResourceLogStore {
    pub fn new(path: PathBuf) -> Self {
        Self::with_options(path, RESOURCE_LOG_RETENTION_MS, COMPACT_EVERY_WRITES)
    }

    pub(crate) fn with_options(path: PathBuf, retention_ms: u64, compact_every: usize) -> Self {
        Self {
            path,
            retention_ms,
            compact_every: compact_every.max(1),
            state: Mutex::new(LogState {
                initialized: false,
                writes_since_compact: 0,
            }),
        }
    }

    /// Appends one sanitized NDJSON sample and periodically compacts the file
    /// to retain only the most recent 2 hours per machine.
    pub fn append(&self, entry: ResourceLogEntry) -> std::io::Result<()> {
        let clean = entry.sanitized();
        let mut line = serde_json::to_string(&clean)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        line.push('\n');

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if !guard.initialized {
            if self.path.exists() {
                compact_file(&self.path, self.retention_ms)?;
            }
            guard.initialized = true;
        }
        {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            file.write_all(line.as_bytes())?;
        }
        guard.writes_since_compact += 1;
        if guard.writes_since_compact >= self.compact_every {
            compact_file(&self.path, self.retention_ms)?;
            guard.writes_since_compact = 0;
        }
        Ok(())
    }
}

struct ParsedLine {
    raw: String,
    ts_ms: u64,
    machine: String,
    series_key: (String, NodeRole, String),
}

fn compact_file(path: &Path, retention_ms: u64) -> std::io::Result<()> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let mut reader = BufReader::new(file);
    let mut parsed: Vec<ParsedLine> = Vec::new();
    let mut max_ts_by_machine: HashMap<String, u64> = HashMap::new();
    let mut raw_buf: Vec<u8> = Vec::new();

    loop {
        raw_buf.clear();
        let read = reader.read_until(b'\n', &mut raw_buf)?;
        if read == 0 {
            break;
        }
        let Ok(raw) = std::str::from_utf8(&raw_buf) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(hdr) = serde_json::from_str::<LineHeader>(trimmed) else {
            continue;
        };
        let entry_max = max_ts_by_machine.entry(hdr.machine.clone()).or_insert(0);
        if hdr.ts_ms > *entry_max {
            *entry_max = hdr.ts_ms;
        }
        let series_key = (hdr.machine.clone(), hdr.role, hdr.shell.unwrap_or_default());
        parsed.push(ParsedLine {
            raw: trimmed.to_string(),
            ts_ms: hdr.ts_ms,
            machine: hdr.machine,
            series_key,
        });
    }

    let allowed_machines: HashSet<String> = if max_ts_by_machine.len() > MAX_MACHINES {
        let mut ranked: Vec<(String, u64)> = max_ts_by_machine
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked
            .into_iter()
            .take(MAX_MACHINES)
            .map(|(k, _)| k)
            .collect()
    } else {
        max_ts_by_machine.keys().cloned().collect()
    };

    // First filter to each machine's trailing retention window.
    let in_window: Vec<ParsedLine> = parsed
        .into_iter()
        .filter(|item| {
            if !allowed_machines.contains(&item.machine) {
                return false;
            }
            let max_ts = max_ts_by_machine.get(&item.machine).copied().unwrap_or(0);
            item.ts_ms >= max_ts.saturating_sub(retention_ms)
        })
        .collect();

    // Enforce per-series cap by keeping the newest `MAX_ENTRIES_PER_SERIES` lines per series.
    let mut series_counts: HashMap<(String, NodeRole, String), usize> = HashMap::new();
    let mut keep_flags = vec![false; in_window.len()];
    for (idx, item) in in_window.iter().enumerate().rev() {
        let count = series_counts.entry(item.series_key.clone()).or_insert(0);
        if *count < MAX_ENTRIES_PER_SERIES {
            *count += 1;
            keep_flags[idx] = true;
        }
    }

    let tmp_path = path.with_extension("log.tmp");
    {
        let mut tmp = File::create(&tmp_path)?;
        for (item, keep) in in_window.into_iter().zip(keep_flags) {
            if keep {
                tmp.write_all(item.raw.as_bytes())?;
                tmp.write_all(b"\n")?;
            }
        }
        tmp.flush()?;
    }
    std::fs::rename(&tmp_path, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(machine: &str, role: NodeRole, ts_ms: u64, mem: u64) -> ResourceLogEntry {
        ResourceLogEntry {
            ts: format_ts_rfc3339(ts_ms),
            ts_ms,
            machine: machine.to_string(),
            hostname: Some(format!("{machine}.local")),
            role,
            shell: Some(if role == NodeRole::Central {
                "central".to_string()
            } else {
                "tauri".to_string()
            }),
            process: Some(ProcessResourceStats {
                pid: 42,
                memory_bytes: mem,
                memory_peak_bytes: mem,
                cpu_time_us: 1000,
                thread_count: 4,
                shell_memory_bytes: 0,
                shell_cpu_time_us: 0,
                shell_process_count: 0,
            }),
            modules: Vec::new(),
        }
    }

    #[test]
    fn retains_only_latest_two_hours_per_machine_and_preserves_other_machines() {
        let tmp = tempfile::tempdir().unwrap();
        let log_path = tmp.path().join("logs").join("resource.log");
        let store = ResourceLogStore::with_options(log_path.clone(), RESOURCE_LOG_RETENTION_MS, 5);

        let hour = 60 * 60 * 1_000u64;
        let base = 1_700_000_000_000u64;

        // Machine A logs at t=0, t=1h; Machine B logs at t=0 and t=30m (goes offline earlier).
        store
            .append(sample_entry("mac-a", NodeRole::Central, base, 100))
            .unwrap();
        store
            .append(sample_entry("mac-a", NodeRole::Central, base + hour, 200))
            .unwrap();
        store
            .append(sample_entry("mac-b", NodeRole::Peer, base, 300))
            .unwrap();
        store
            .append(sample_entry("mac-b", NodeRole::Peer, base + hour / 2, 400))
            .unwrap();

        // 5th write advances Machine A to t=3h and triggers automatic compaction via append().
        store
            .append(sample_entry(
                "mac-a",
                NodeRole::Central,
                base + 3 * hour,
                500,
            ))
            .unwrap();

        let text = std::fs::read_to_string(&log_path).unwrap();
        let entries: Vec<ResourceLogEntry> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();

        let mac_a_ts: Vec<u64> = entries
            .iter()
            .filter(|e| e.machine == "mac-a")
            .map(|e| e.ts_ms)
            .collect();
        let mac_b_ts: Vec<u64> = entries
            .iter()
            .filter(|e| e.machine == "mac-b")
            .map(|e| e.ts_ms)
            .collect();

        assert_eq!(mac_a_ts, vec![base + hour, base + 3 * hour]);
        assert_eq!(mac_b_ts, vec![base, base + hour / 2]);
    }

    #[test]
    fn skips_corrupted_and_invalid_utf8_lines_during_compaction() {
        let tmp = tempfile::tempdir().unwrap();
        let log_path = tmp.path().join("logs").join("resource.log");
        std::fs::create_dir_all(log_path.parent().unwrap()).unwrap();
        let ts1 = 1_700_000_000_000u64;
        let ts2 = ts1 + 5_000;
        let existing_valid =
            serde_json::to_string(&sample_entry("mac-a", NodeRole::Peer, ts1, 256)).unwrap();
        let mut raw = Vec::new();
        raw.extend_from_slice(b"not valid json\n");
        raw.extend_from_slice(b"\xff\xfe\x80invalid-utf8-line\n");
        raw.extend_from_slice(existing_valid.as_bytes());
        raw.push(b'\n');
        raw.extend_from_slice(b"{\"broken\":true}\n");
        std::fs::write(&log_path, &raw).unwrap();

        let store = ResourceLogStore::with_options(log_path.clone(), RESOURCE_LOG_RETENTION_MS, 1);
        store
            .append(sample_entry("mac-a", NodeRole::Peer, ts2, 512))
            .unwrap();

        let text = std::fs::read_to_string(&log_path).unwrap();
        let entries: Vec<ResourceLogEntry> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].ts_ms, ts1);
        assert_eq!(entries[1].ts_ms, ts2);
    }
}
