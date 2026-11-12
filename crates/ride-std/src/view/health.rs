//! Pure process-resource display formatting.

use crate::platform::rt::ResourceSnapshot;

pub fn resource_line(
    daemon: Option<&ResourceSnapshot>,
    client: &ResourceSnapshot,
    client_label: &str,
) -> String {
    let side = |label: &str, snap: &ResourceSnapshot| {
        let mib = snap.process_mem_bytes / (1024 * 1024);
        let cpu = snap.process_cpu_pct.max(0.0);
        format!("{label} CPU {cpu:.0}% MEM {mib}M")
    };
    if daemon.is_some_and(|d| d.pid != 0 && d.pid == std::process::id()) {
        return format!("PERFORMANCE USAGE - {}", side("DAEMON (embedded)", client));
    }
    let daemon = match daemon {
        Some(d) => side("DAEMON", d),
        None => "DAEMON CPU 0% MEM 0M".to_string(),
    };
    format!(
        "PERFORMANCE USAGE - {daemon} | {}",
        side(client_label, client)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_separate_daemon_is_named_apart_from_the_client() {
        let daemon = ResourceSnapshot {
            pid: u32::MAX,
            process_cpu_pct: 1.2,
            process_mem_bytes: 56 * 1024 * 1024,
            host_cpu_pct: 10.4,
            host_mem_used_bytes: 2144 * 1024 * 1024,
        };
        let line = resource_line(Some(&daemon), &ResourceSnapshot::default(), "TUI");
        assert!(line.contains("DAEMON CPU 1% MEM 56M"), "{line}");
        assert!(line.contains("| TUI"), "{line}");
    }

    #[test]
    fn an_embedded_daemon_folds_into_one_measurement() {
        let daemon = ResourceSnapshot {
            pid: std::process::id(),
            ..ResourceSnapshot::default()
        };
        let client = ResourceSnapshot {
            process_cpu_pct: 2.0,
            process_mem_bytes: 64 * 1024 * 1024,
            ..ResourceSnapshot::default()
        };
        let line = resource_line(Some(&daemon), &client, "GUI");
        assert_eq!(line, "PERFORMANCE USAGE - DAEMON (embedded) CPU 2% MEM 64M");
    }
}
