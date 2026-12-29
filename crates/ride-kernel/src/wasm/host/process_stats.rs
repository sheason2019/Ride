//! Cross-platform OS process resource sampling (`memory_bytes`, peak memory,
//! cumulative CPU time, and thread count) used to distinguish total Ride
//! host/shell resource consumption from per-module WASM usage.

use serde::{Deserialize, Serialize};

/// OS-level resource footprint for a Ride host/shell process (plus optional
/// attached Shell helper processes such as Tauri's WebView renderer/GPU/network
/// helpers).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessResourceStats {
    /// OS PID of the primary host/shell process.
    pub pid: u32,
    /// Resident / physical memory footprint of the primary host process (bytes).
    /// Includes the process's mounted WASM linear memory, Wasmtime JIT,
    /// Tokio/Zenoh runtime, and in-process Shell UI (Ratatui / Tauri Rust host).
    pub memory_bytes: u64,
    /// Peak physical memory footprint of the primary host process (bytes).
    pub memory_peak_bytes: u64,
    /// Cumulative OS CPU time (user + kernel, microseconds) of the primary process.
    pub cpu_time_us: u64,
    /// Live OS thread count of the primary process (0 if unavailable).
    pub thread_count: u32,
    /// Additional physical memory from attached Shell helper processes
    /// (e.g. Tauri WKWebView / WebView2 / WebKitGTK helper processes).
    #[serde(default)]
    pub shell_memory_bytes: u64,
    /// Cumulative OS CPU time (microseconds) of attached Shell helper processes.
    #[serde(default)]
    pub shell_cpu_time_us: u64,
    /// Number of attached Shell helper processes included above.
    #[serde(default)]
    pub shell_process_count: u32,
}

/// Samples OS process resource metrics for `pid`, or `None` if unavailable.
pub fn sample_process_stats(pid: u32) -> Option<ProcessResourceStats> {
    if pid == 0 {
        return None;
    }
    platform::sample_pid(pid)
}

/// Samples OS process resource metrics for the current Ride process.
pub fn sample_self_process_stats() -> ProcessResourceStats {
    let pid = std::process::id();
    sample_process_stats(pid).unwrap_or(ProcessResourceStats {
        pid,
        ..Default::default()
    })
}

#[cfg(target_os = "macos")]
mod platform {
    use super::ProcessResourceStats;
    use std::mem::MaybeUninit;
    use std::sync::OnceLock;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
    }

    fn timebase() -> (u64, u64) {
        static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
        *TIMEBASE.get_or_init(|| {
            let mut info = MachTimebaseInfo { numer: 1, denom: 1 };
            // SAFETY: `info` is a valid aligned `MachTimebaseInfo` struct on the stack.
            let rc = unsafe { mach_timebase_info(&raw mut info) };
            if rc == 0 && info.denom > 0 {
                (u64::from(info.numer), u64::from(info.denom))
            } else {
                (1, 1)
            }
        })
    }

    fn abstime_to_us(ticks: u64) -> u64 {
        let (numer, denom) = timebase();
        let ns = (u128::from(ticks) * u128::from(numer)) / u128::from(denom);
        u64::try_from(ns / 1_000).unwrap_or(u64::MAX)
    }

    pub(super) fn sample_pid(pid: u32) -> Option<ProcessResourceStats> {
        let c_pid = libc::c_int::try_from(pid).ok()?;
        let mut rusage = MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: `rusage` is a valid zero-initialized `rusage_info_v4` buffer matching
        // `RUSAGE_INFO_V4`; `proc_pid_rusage` expects a `rusage_info_t *` pointing to it.
        let rc = unsafe {
            libc::proc_pid_rusage(
                c_pid,
                libc::RUSAGE_INFO_V4,
                (&raw mut rusage).cast::<libc::rusage_info_t>(),
            )
        };
        if rc != 0 {
            return None;
        }
        // SAFETY: `proc_pid_rusage` returned 0 and populated `rusage`.
        let info = unsafe { rusage.assume_init() };
        let memory_bytes = if info.ri_phys_footprint > 0 {
            info.ri_phys_footprint
        } else {
            info.ri_resident_size
        };
        let memory_peak_bytes = info.ri_lifetime_max_phys_footprint.max(memory_bytes);
        let cpu_time_us = abstime_to_us(info.ri_user_time.saturating_add(info.ri_system_time));

        let mut task_info = MaybeUninit::<libc::proc_taskinfo>::zeroed();
        let task_size = libc::c_int::try_from(std::mem::size_of::<libc::proc_taskinfo>()).ok()?;
        // SAFETY: `task_info` is a valid zero-initialized `proc_taskinfo` buffer of `task_size`.
        let task_rc = unsafe {
            libc::proc_pidinfo(
                c_pid,
                libc::PROC_PIDTASKINFO,
                0,
                (&raw mut task_info).cast::<libc::c_void>(),
                task_size,
            )
        };
        let thread_count = if task_rc == task_size {
            // SAFETY: `proc_pidinfo` returned the exact byte length of `proc_taskinfo`.
            let ti = unsafe { task_info.assume_init() };
            u32::try_from(ti.pti_threadnum).unwrap_or(0)
        } else {
            0
        };

        Some(ProcessResourceStats {
            pid,
            memory_bytes,
            memory_peak_bytes,
            cpu_time_us,
            thread_count,
            shell_memory_bytes: 0,
            shell_cpu_time_us: 0,
            shell_process_count: 0,
        })
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod platform {
    use super::ProcessResourceStats;
    use std::sync::OnceLock;

    fn clock_ticks_per_sec() -> u64 {
        static TICKS: OnceLock<u64> = OnceLock::new();
        *TICKS.get_or_init(|| {
            // SAFETY: `sysconf(_SC_CLK_TCK)` is a thread-safe POSIX query.
            let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
            u64::try_from(hz).ok().filter(|&v| v > 0).unwrap_or(100)
        })
    }

    fn parse_kib_field(status: &str, prefix: &str) -> u64 {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix(prefix) {
                if let Some(tok) = rest.split_whitespace().next()
                    && let Ok(kib) = tok.parse::<u64>()
                {
                    return kib.saturating_mul(1024);
                }
            }
        }
        0
    }

    fn parse_u32_field(status: &str, prefix: &str) -> u32 {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix(prefix)
                && let Some(tok) = rest.split_whitespace().next()
                && let Ok(val) = tok.parse::<u32>()
            {
                return val;
            }
        }
        0
    }

    pub(super) fn sample_pid(pid: u32) -> Option<ProcessResourceStats> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let memory_bytes = parse_kib_field(&status, "VmRSS:");
        let memory_peak_bytes = parse_kib_field(&status, "VmHWM:").max(memory_bytes);
        let thread_count = parse_u32_field(&status, "Threads:");

        let cpu_time_us = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                // Fields after the closing `)` of comm start at field 3 (`state`).
                // `utime` is field 14 (index 11) and `stime` is field 15 (index 12).
                let after_comm = stat.rsplit_once(')')?.1;
                let mut fields = after_comm.split_whitespace();
                let utime = fields.nth(11)?.parse::<u64>().ok()?;
                let stime = fields.next()?.parse::<u64>().ok()?;
                let total_ticks = utime.saturating_add(stime);
                let hz = clock_ticks_per_sec();
                let us = (u128::from(total_ticks) * 1_000_000) / u128::from(hz);
                u64::try_from(us).ok()
            })
            .unwrap_or(0);

        Some(ProcessResourceStats {
            pid,
            memory_bytes,
            memory_peak_bytes,
            cpu_time_us,
            thread_count,
            shell_memory_bytes: 0,
            shell_cpu_time_us: 0,
            shell_process_count: 0,
        })
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::ProcessResourceStats;
    use std::ffi::c_void;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    impl FileTime {
        fn to_us(&self) -> u64 {
            let ticks_100ns =
                (u64::from(self.dw_high_date_time) << 32) | u64::from(self.dw_low_date_time);
            ticks_100ns / 10
        }
    }

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    pub(super) fn sample_pid(pid: u32) -> Option<ProcessResourceStats> {
        let is_self = pid == std::process::id();
        // SAFETY: `GetCurrentProcess` returns a pseudo-handle that does not need closing;
        // `OpenProcess` returns either null or an owned handle closed before returning.
        let handle = unsafe {
            if is_self {
                GetCurrentProcess()
            } else {
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
            }
        };
        if handle.is_null() {
            return None;
        }
        let mut mem = ProcessMemoryCounters {
            cb: u32::try_from(std::mem::size_of::<ProcessMemoryCounters>()).unwrap_or(0),
            ..Default::default()
        };
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        // SAFETY: `handle` is valid and all out-pointers reference initialized stack structs.
        let mem_ok = unsafe { K32GetProcessMemoryInfo(handle, &raw mut mem, mem.cb) != 0 };
        let time_ok = unsafe {
            GetProcessTimes(
                handle,
                &raw mut creation,
                &raw mut exit,
                &raw mut kernel,
                &raw mut user,
            ) != 0
        };
        if !is_self {
            // SAFETY: `handle` was returned by `OpenProcess` and is non-null.
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
        if !mem_ok && !time_ok {
            return None;
        }
        let memory_bytes = u64::try_from(mem.working_set_size).unwrap_or(0);
        let memory_peak_bytes = u64::try_from(mem.peak_working_set_size)
            .unwrap_or(0)
            .max(memory_bytes);
        let cpu_time_us = if time_ok {
            kernel.to_us().saturating_add(user.to_us())
        } else {
            0
        };
        Some(ProcessResourceStats {
            pid,
            memory_bytes,
            memory_peak_bytes,
            cpu_time_us,
            thread_count: 0,
            shell_memory_bytes: 0,
            shell_cpu_time_us: 0,
            shell_process_count: 0,
        })
    }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "android",
    target_os = "windows"
)))]
mod platform {
    use super::ProcessResourceStats;

    pub(super) fn sample_pid(_pid: u32) -> Option<ProcessResourceStats> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_self_process_stats_reports_real_pid_and_memory() {
        let stats = sample_self_process_stats();
        assert_eq!(stats.pid, std::process::id());
        #[cfg(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "android",
            target_os = "windows"
        ))]
        {
            assert!(
                stats.memory_bytes > 0,
                "expected non-zero host memory_bytes"
            );
            assert!(stats.memory_peak_bytes >= stats.memory_bytes);
        }
    }
}
