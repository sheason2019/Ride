//! Lock-free Tier-1 per-module resource tracing for WASIp3 components:
//! - WASM linear memory & table tracking via [`TrackedResourceLimiter`]
//! - Poll-level CPU execution time & max stall tracking via [`PollTimedFuture`]
//! - Bus, HTTP, SQLite, child-process, and on-demand disk footprint snapshots.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use wasmtime::{ResourceLimiter, StoreLimits};

use super::process_stats::ProcessResourceStats;
use crate::foundation::NodeRole;

/// Point-in-time Tier-1 resource usage snapshot for one mounted WASM module.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleResourceStats {
    pub id: String,
    pub active: bool,
    pub uptime_ms: u64,
    // WASM linear memory & tables
    pub wasm_memory_bytes: u64,
    pub wasm_memory_peak_bytes: u64,
    pub wasm_table_elements: u64,
    pub memory_grow_failures: u64,
    // CPU / scheduler (`store.run_concurrent` poll timing)
    pub cpu_time_us: u64,
    pub poll_count: u64,
    pub max_poll_us: u64,
    // Bus & HTTP I/O
    pub bus_rx_msgs: u64,
    pub bus_rx_bytes: u64,
    pub bus_tx_msgs: u64,
    pub bus_tx_bytes: u64,
    pub active_deliveries: u64,
    pub active_subscriptions: u64,
    pub http_in_requests: u64,
    pub http_out_requests: u64,
    // Host-backed SQLite
    pub sqlite_open_conns: u64,
    pub sqlite_queries: u64,
    pub sqlite_time_us: u64,
    pub sqlite_cache_bytes: u64,
    // Host child processes (`host_exec`)
    pub process_spawns: u64,
    pub process_active: u64,
    pub process_stdio_bytes: u64,
    // On-demand disk footprint
    pub sandbox_disk_bytes: u64,
    pub code_disk_bytes: u64,
}

/// Resource usage snapshot for a single Ride kernel node (Central or Peer).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeResourceSnapshot {
    pub role: NodeRole,
    pub captured_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessResourceStats>,
    #[serde(default)]
    pub modules: Vec<ModuleResourceStats>,
}

/// Combined Central + local Peer resource trace collected by a host application.
///
/// When `is_remote` is `true`, `central` was fetched over the Zenoh network
/// (`ride-network`) from the remote Central node while `local` reflects this
/// device's Peer runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterResourceSnapshot {
    pub is_remote: bool,
    pub central_url: String,
    pub captured_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub central: Option<NodeResourceSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub central_error: Option<String>,
    pub local: NodeResourceSnapshot,
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// Lock-free atomic telemetry counters shared between `WasmModule`, `HostState`,
/// and the module's Wasmtime `Store`.
#[derive(Default)]
pub struct ModuleTelemetry {
    started_at: OnceLock<Instant>,
    wasm_memory_bytes: AtomicU64,
    wasm_memory_peak_bytes: AtomicU64,
    wasm_table_elements: AtomicU64,
    memory_grow_failures: AtomicU64,
    cpu_time_ns: AtomicU64,
    poll_count: AtomicU64,
    max_poll_ns: AtomicU64,
    bus_rx_msgs: AtomicU64,
    bus_rx_bytes: AtomicU64,
    bus_tx_msgs: AtomicU64,
    bus_tx_bytes: AtomicU64,
    http_in_requests: AtomicU64,
    http_out_requests: AtomicU64,
    sqlite_open_conns: AtomicU64,
    sqlite_queries: AtomicU64,
    sqlite_time_ns: AtomicU64,
    sqlite_cache_bytes: AtomicI64,
    process_spawns: AtomicU64,
    process_active: AtomicU64,
    process_stdio_bytes: AtomicU64,
}

impl ModuleTelemetry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_started(&self) {
        let _ = self.started_at.set(Instant::now());
    }

    pub fn add_wasm_memory(&self, delta: usize) {
        let delta = u64::try_from(delta).unwrap_or(u64::MAX);
        if delta == 0 {
            return;
        }
        let next = self
            .wasm_memory_bytes
            .fetch_add(delta, Ordering::Relaxed)
            .saturating_add(delta);
        self.wasm_memory_peak_bytes
            .fetch_max(next, Ordering::Relaxed);
    }

    pub fn sub_wasm_memory(&self, delta: usize) {
        let delta = u64::try_from(delta).unwrap_or(u64::MAX);
        if delta == 0 {
            return;
        }
        let _ = self
            .wasm_memory_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(delta))
            });
    }

    pub fn add_wasm_table_elements(&self, delta: usize) {
        let delta = u64::try_from(delta).unwrap_or(u64::MAX);
        if delta > 0 {
            self.wasm_table_elements.fetch_add(delta, Ordering::Relaxed);
        }
    }

    pub fn sub_wasm_table_elements(&self, delta: usize) {
        let delta = u64::try_from(delta).unwrap_or(u64::MAX);
        if delta == 0 {
            return;
        }
        let _ = self
            .wasm_table_elements
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(delta))
            });
    }

    pub fn record_memory_grow_failure(&self) {
        self.memory_grow_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub fn clear_live_store_allocations(&self) {
        self.wasm_memory_bytes.store(0, Ordering::Relaxed);
        self.wasm_table_elements.store(0, Ordering::Relaxed);
    }

    pub fn record_poll(&self, elapsed_ns: u64) {
        self.poll_count.fetch_add(1, Ordering::Relaxed);
        self.cpu_time_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
        self.max_poll_ns.fetch_max(elapsed_ns, Ordering::Relaxed);
    }

    pub fn record_bus_rx(&self, bytes: usize) {
        self.bus_rx_msgs.fetch_add(1, Ordering::Relaxed);
        self.bus_rx_bytes
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    pub fn record_bus_tx(&self, bytes: usize) {
        self.bus_tx_msgs.fetch_add(1, Ordering::Relaxed);
        self.bus_tx_bytes
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    pub fn record_http_in(&self) {
        self.http_in_requests.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_http_out(&self) {
        self.http_out_requests.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_sqlite_conn(&self) {
        self.sqlite_open_conns.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dec_sqlite_conn(&self) {
        let _ = self
            .sqlite_open_conns
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(1))
            });
    }

    pub fn record_sqlite_queries(&self, count: u64, elapsed_ns: u64) {
        self.sqlite_queries.fetch_add(count, Ordering::Relaxed);
        self.sqlite_time_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
    }

    pub fn adjust_sqlite_cache_bytes(&self, delta: i64) {
        if delta != 0 {
            self.sqlite_cache_bytes.fetch_add(delta, Ordering::Relaxed);
        }
    }

    pub fn inc_process(&self) {
        self.process_spawns.fetch_add(1, Ordering::Relaxed);
        self.process_active.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dec_process(&self) {
        let _ = self
            .process_active
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(1))
            });
    }

    pub fn record_process_stdio(&self, bytes: usize) {
        if bytes > 0 {
            self.process_stdio_bytes
                .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
    }

    pub fn snapshot(
        &self,
        id: &str,
        active: bool,
        active_deliveries: usize,
        active_subscriptions: usize,
    ) -> ModuleResourceStats {
        let uptime_ms = self
            .started_at
            .get()
            .and_then(|start| u64::try_from(start.elapsed().as_millis()).ok())
            .unwrap_or(0);
        let sqlite_cache_raw = self.sqlite_cache_bytes.load(Ordering::Relaxed);
        ModuleResourceStats {
            id: id.to_string(),
            active,
            uptime_ms,
            wasm_memory_bytes: self.wasm_memory_bytes.load(Ordering::Relaxed),
            wasm_memory_peak_bytes: self.wasm_memory_peak_bytes.load(Ordering::Relaxed),
            wasm_table_elements: self.wasm_table_elements.load(Ordering::Relaxed),
            memory_grow_failures: self.memory_grow_failures.load(Ordering::Relaxed),
            cpu_time_us: self.cpu_time_ns.load(Ordering::Relaxed) / 1_000,
            poll_count: self.poll_count.load(Ordering::Relaxed),
            max_poll_us: self.max_poll_ns.load(Ordering::Relaxed) / 1_000,
            bus_rx_msgs: self.bus_rx_msgs.load(Ordering::Relaxed),
            bus_rx_bytes: self.bus_rx_bytes.load(Ordering::Relaxed),
            bus_tx_msgs: self.bus_tx_msgs.load(Ordering::Relaxed),
            bus_tx_bytes: self.bus_tx_bytes.load(Ordering::Relaxed),
            active_deliveries: u64::try_from(active_deliveries).unwrap_or(u64::MAX),
            active_subscriptions: u64::try_from(active_subscriptions).unwrap_or(u64::MAX),
            http_in_requests: self.http_in_requests.load(Ordering::Relaxed),
            http_out_requests: self.http_out_requests.load(Ordering::Relaxed),
            sqlite_open_conns: self.sqlite_open_conns.load(Ordering::Relaxed),
            sqlite_queries: self.sqlite_queries.load(Ordering::Relaxed),
            sqlite_time_us: self.sqlite_time_ns.load(Ordering::Relaxed) / 1_000,
            sqlite_cache_bytes: u64::try_from(sqlite_cache_raw.max(0)).unwrap_or(0),
            process_spawns: self.process_spawns.load(Ordering::Relaxed),
            process_active: self.process_active.load(Ordering::Relaxed),
            process_stdio_bytes: self.process_stdio_bytes.load(Ordering::Relaxed),
            sandbox_disk_bytes: 0,
            code_disk_bytes: 0,
        }
    }
}

/// Wraps `wasmtime::StoreLimits` to enforce limits while recording exact
/// per-store linear memory and table allocations across all core instances in a
/// component.
pub struct TrackedResourceLimiter {
    inner: StoreLimits,
    telemetry: Arc<ModuleTelemetry>,
    last_memory_delta: Option<usize>,
    last_table_delta: Option<usize>,
}

impl TrackedResourceLimiter {
    pub fn new(inner: StoreLimits, telemetry: Arc<ModuleTelemetry>) -> Self {
        Self {
            inner,
            telemetry,
            last_memory_delta: None,
            last_table_delta: None,
        }
    }
}

impl Drop for TrackedResourceLimiter {
    fn drop(&mut self) {
        self.telemetry.clear_live_store_allocations();
    }
}

impl ResourceLimiter for TrackedResourceLimiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.last_memory_delta = None;
        if let Some(max) = maximum
            && desired > max
        {
            self.telemetry.record_memory_grow_failure();
            return Ok(false);
        }
        let allowed = self.inner.memory_growing(current, desired, maximum)?;
        if allowed {
            let delta = desired.saturating_sub(current);
            self.telemetry.add_wasm_memory(delta);
            self.last_memory_delta = Some(delta);
        } else {
            self.telemetry.record_memory_grow_failure();
        }
        Ok(allowed)
    }

    fn memory_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        if let Some(delta) = self.last_memory_delta.take() {
            self.telemetry.sub_wasm_memory(delta);
        }
        self.telemetry.record_memory_grow_failure();
        self.inner.memory_grow_failed(error)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.last_table_delta = None;
        if let Some(max) = maximum
            && desired > max
        {
            return Ok(false);
        }
        let allowed = self.inner.table_growing(current, desired, maximum)?;
        if allowed {
            let delta = desired.saturating_sub(current);
            self.telemetry.add_wasm_table_elements(delta);
            self.last_table_delta = Some(delta);
        }
        Ok(allowed)
    }

    fn table_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        if let Some(delta) = self.last_table_delta.take() {
            self.telemetry.sub_wasm_table_elements(delta);
        }
        self.inner.table_grow_failed(error)
    }

    fn instances(&self) -> usize {
        self.inner.instances()
    }

    fn tables(&self) -> usize {
        self.inner.tables()
    }

    fn memories(&self) -> usize {
        self.inner.memories()
    }
}

/// Future wrapper that measures active `Future::poll` execution time for a
/// module's `store.run_concurrent` loop without modifying Cranelift/Pulley codegen.
pub struct PollTimedFuture<T> {
    inner: Pin<Box<dyn Future<Output = T> + Send>>,
    telemetry: Arc<ModuleTelemetry>,
}

impl<T> PollTimedFuture<T> {
    pub fn new(
        future: impl Future<Output = T> + Send + 'static,
        telemetry: Arc<ModuleTelemetry>,
    ) -> Self {
        Self {
            inner: Box::pin(future),
            telemetry,
        }
    }
}

impl<T> Future for PollTimedFuture<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let start = Instant::now();
        let output = self.inner.as_mut().poll(cx);
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.telemetry.record_poll(elapsed_ns);
        output
    }
}

const DISK_SIZE_CACHE_TTL: Duration = Duration::from_secs(5);

/// Computes the total size in bytes of regular files under `root` without
/// following symlinks (bounded depth to stay fast and loop-safe). Results are
/// cached briefly per path so high-frequency (500ms) resource streaming avoids
/// repetitive directory walks while live memory/CPU/bus atomics stay instant.
pub(crate) fn dir_size_bytes(root: &Path) -> u64 {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (Instant, u64)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let now = Instant::now();
    if let Ok(guard) = cache.lock()
        && let Some(&(ts, cached)) = guard.get(root)
        && now.saturating_duration_since(ts) < DISK_SIZE_CACHE_TTL
    {
        return cached;
    }
    fn walk(dir: &Path, depth: usize, total: &mut u64) {
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_file() {
                *total = total.saturating_add(meta.len());
            } else if ft.is_dir() {
                walk(&entry.path(), depth - 1, total);
            }
        }
    }
    let mut total = 0u64;
    walk(root, 16, &mut total);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 256 {
            guard.retain(|_, (ts, _)| now.saturating_duration_since(*ts) < DISK_SIZE_CACHE_TTL);
        }
        guard.insert(root.to_path_buf(), (now, total));
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_limiter_tracks_multi_memory_growth_peak_and_rollback() {
        let telemetry = Arc::new(ModuleTelemetry::new());
        let limits = wasmtime::StoreLimitsBuilder::new()
            .memory_size(256 * 1024)
            .table_elements(64)
            .build();
        let mut limiter = TrackedResourceLimiter::new(limits, Arc::clone(&telemetry));

        // Core memory #1 grows 0 -> 64 KiB
        assert!(limiter.memory_growing(0, 65_536, None).unwrap());
        // Core memory #2 grows 0 -> 128 KiB (total = 192 KiB)
        assert!(limiter.memory_growing(0, 131_072, None).unwrap());
        let snap = telemetry.snapshot("local/demo", true, 1, 2);
        assert_eq!(snap.wasm_memory_bytes, 196_608);
        assert_eq!(snap.wasm_memory_peak_bytes, 196_608);

        // Simulated OS failure rolls back the last approved delta (128 KiB), preserving peak
        limiter
            .memory_grow_failed(wasmtime::Error::msg("os oom"))
            .unwrap();
        let snap = telemetry.snapshot("local/demo", true, 0, 0);
        assert_eq!(snap.wasm_memory_bytes, 65_536);
        assert_eq!(snap.wasm_memory_peak_bytes, 196_608);
        assert_eq!(snap.memory_grow_failures, 1);

        // Request exceeding declared memory maximum is rejected without inflating usage
        assert!(
            !limiter
                .memory_growing(65_536, 131_072, Some(65_536))
                .unwrap()
        );
        let snap = telemetry.snapshot("local/demo", true, 0, 0);
        assert_eq!(snap.wasm_memory_bytes, 65_536);
        assert_eq!(snap.memory_grow_failures, 2);

        // Table tracking
        assert!(limiter.table_growing(0, 16, None).unwrap());
        assert_eq!(
            telemetry
                .snapshot("local/demo", true, 0, 0)
                .wasm_table_elements,
            16
        );

        // Dropping the store clears live allocations while preserving peak
        drop(limiter);
        let snap = telemetry.snapshot("local/demo", false, 0, 0);
        assert_eq!(snap.wasm_memory_bytes, 0);
        assert_eq!(snap.wasm_table_elements, 0);
        assert_eq!(snap.wasm_memory_peak_bytes, 196_608);
    }

    #[tokio::test]
    async fn poll_timed_future_records_polls_and_cpu_time() {
        let telemetry = Arc::new(ModuleTelemetry::new());
        telemetry.mark_started();
        let fut = PollTimedFuture::new(
            async {
                tokio::task::yield_now().await;
                42
            },
            Arc::clone(&telemetry),
        );
        assert_eq!(fut.await, 42);
        let snap = telemetry.snapshot("local/cpu", true, 0, 0);
        assert!(snap.poll_count >= 2);
    }
}
