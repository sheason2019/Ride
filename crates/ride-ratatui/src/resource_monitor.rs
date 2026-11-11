use ride_kernel::host::ResourceSampler;
use ride_std::health::{ResourceSnapshot, resource_line};
use std::time::{Duration, Instant};

pub const RESOURCE_REFRESH: Duration = Duration::from_secs(1);

pub struct ResourceMonitor {
    line: String,
    sampler: ResourceSampler,
    client: ResourceSnapshot,
    daemon: Option<ResourceSnapshot>,
    last_refresh: Instant,
}

impl ResourceMonitor {
    pub fn new() -> Self {
        Self {
            line: resource_line(None, &ResourceSnapshot::default(), "TUI"),
            sampler: ResourceSampler::new(),
            client: ResourceSnapshot::default(),
            daemon: None,
            last_refresh: Instant::now() - RESOURCE_REFRESH,
        }
    }

    pub fn next_refresh_at(&self) -> Instant {
        self.last_refresh + RESOURCE_REFRESH
    }

    pub fn maybe_refresh_local(&mut self) {
        if self.last_refresh.elapsed() < RESOURCE_REFRESH {
            return;
        }
        self.last_refresh = Instant::now();
        let snap = self.sampler.refresh();
        self.client = ResourceSnapshot {
            pid: snap.pid,
            process_cpu_pct: snap.process_cpu_pct,
            process_mem_bytes: snap.process_mem_bytes,
            host_cpu_pct: snap.host_cpu_pct,
            host_mem_used_bytes: snap.host_mem_used_bytes,
        };
        self.rebuild_line();
    }

    pub fn line(&self) -> String {
        self.line.clone()
    }

    pub fn apply_server(&mut self, snapshot: ResourceSnapshot) {
        self.daemon = Some(snapshot);
        self.rebuild_line();
    }

    fn rebuild_line(&mut self) {
        self.line = resource_line(self.daemon.as_ref(), &self.client, "TUI");
    }
}

impl Default for ResourceMonitor {
    fn default() -> Self {
        Self::new()
    }
}
