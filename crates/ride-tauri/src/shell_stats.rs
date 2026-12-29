//! Platform-specific WebView shell helper process telemetry for `ride-tauri`.
//!
//! Captures the auxiliary renderer / GPU / network processes owned by Tauri's
//! WebView (`WKWebView` on macOS, `WebKitGTK` on Linux, `WebView2` on Windows)
//! so the Resource Monitor can separate Shell overhead from Kernel and WASM
//! module usage.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ride_kernel::{ProcessResourceStats, ShellProcessOverlay};

const WEBVIEW_PID_CACHE_TTL: Duration = Duration::from_secs(5);

struct PidCacheEntry {
    captured_at: Instant,
    pids: BTreeSet<u32>,
}

#[derive(Default)]
struct WebviewPidCache {
    entry: Mutex<Option<PidCacheEntry>>,
}

impl WebviewPidCache {
    fn global() -> &'static Self {
        static CACHE: OnceLock<WebviewPidCache> = OnceLock::new();
        CACHE.get_or_init(Self::default)
    }

    fn fresh_pids(&self, now: Instant) -> Option<BTreeSet<u32>> {
        let guard = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.as_ref()?;
        if now.saturating_duration_since(entry.captured_at) < WEBVIEW_PID_CACHE_TTL {
            Some(entry.pids.clone())
        } else {
            None
        }
    }

    fn store(&self, now: Instant, pids: BTreeSet<u32>) {
        *self.entry.lock().unwrap_or_else(|e| e.into_inner()) = Some(PidCacheEntry {
            captured_at: now,
            pids,
        });
    }

    fn invalidate(&self) {
        *self.entry.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    async fn collect_with<Discover, Fut, Sample, SampleFut>(
        &self,
        now: Instant,
        self_pid: u32,
        discover: Discover,
        sample: Sample,
    ) -> ShellProcessOverlay
    where
        Discover: FnOnce() -> Fut,
        Fut: Future<Output = BTreeSet<u32>>,
        Sample: Fn(BTreeSet<u32>) -> SampleFut,
        SampleFut: Future<Output = (ShellProcessOverlay, bool)>,
    {
        if let Some(cached) = self.fresh_pids(now) {
            if cached.is_empty() {
                return ShellProcessOverlay::default();
            }
            let (overlay, all_alive) = sample(cached).await;
            if all_alive {
                return overlay;
            }
            self.invalidate();
        }
        let discovered: BTreeSet<u32> = discover()
            .await
            .into_iter()
            .filter(|&pid| pid != 0 && pid != self_pid)
            .collect();
        self.store(now, discovered.clone());
        if discovered.is_empty() {
            return ShellProcessOverlay::default();
        }
        sample(discovered).await.0
    }
}

fn sum_helper_pids_with<F>(
    pids: &BTreeSet<u32>,
    self_pid: u32,
    mut sampler: F,
) -> (ShellProcessOverlay, bool)
where
    F: FnMut(u32) -> Option<ProcessResourceStats>,
{
    let mut out = ShellProcessOverlay::default();
    let mut all_alive = true;
    for &pid in pids {
        if pid == 0 || pid == self_pid {
            continue;
        }
        if let Some(stats) = sampler(pid) {
            out.memory_bytes = out.memory_bytes.saturating_add(stats.memory_bytes);
            out.cpu_time_us = out.cpu_time_us.saturating_add(stats.cpu_time_us);
            out.process_count = out.process_count.saturating_add(1);
        } else {
            all_alive = false;
        }
    }
    (out, all_alive)
}

pub async fn collect_webview_shell_stats(app: &tauri::AppHandle) -> ShellProcessOverlay {
    let self_pid = std::process::id();
    WebviewPidCache::global()
        .collect_with(
            Instant::now(),
            self_pid,
            || platform::discover_webview_pids(app),
            move |pids| async move {
                tokio::task::spawn_blocking(move || {
                    sum_helper_pids_with(&pids, self_pid, ride_kernel::sample_process_stats)
                })
                .await
                .unwrap_or_default()
            },
        )
        .await
}

#[cfg(target_os = "macos")]
mod platform {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use objc2::runtime::AnyObject;
    use objc2::{msg_send, sel};
    use tauri::Manager;

    macro_rules! try_pid {
        ($obj:expr, $sel:ident) => {{
            let o: *const AnyObject = $obj;
            if !o.is_null() {
                // SAFETY: `o` is a live Objective-C object obtained from `WKWebView`
                // on the main thread for the duration of `with_webview`.
                let obj_ref = unsafe { &*o };
                // SAFETY: `respondsToSelector:` is implemented by every NSObject.
                let responds: bool = unsafe { msg_send![obj_ref, respondsToSelector: sel!($sel)] };
                if responds {
                    // SAFETY: Verified via `respondsToSelector:` that this WebKit object
                    // implements the `pid_t` (`i32`) getter `$sel`.
                    let pid: i32 = unsafe { msg_send![obj_ref, $sel] };
                    u32::try_from(pid).ok().filter(|&p| p > 0)
                } else {
                    None
                }
            } else {
                None
            }
        }};
    }

    macro_rules! try_obj {
        ($obj:expr, $sel:ident) => {{
            let o: *const AnyObject = $obj;
            if !o.is_null() {
                // SAFETY: `o` is a live Objective-C object obtained from `WKWebView`
                // on the main thread for the duration of `with_webview`.
                let obj_ref = unsafe { &*o };
                // SAFETY: `respondsToSelector:` is implemented by every NSObject.
                let responds: bool = unsafe { msg_send![obj_ref, respondsToSelector: sel!($sel)] };
                if responds {
                    // SAFETY: Verified via `respondsToSelector:` that this WebKit object
                    // implements the object property getter `$sel`.
                    let ptr: *const AnyObject = unsafe { msg_send![obj_ref, $sel] };
                    ptr
                } else {
                    std::ptr::null()
                }
            } else {
                std::ptr::null()
            }
        }};
    }

    pub(super) async fn discover_webview_pids(app: &tauri::AppHandle) -> BTreeSet<u32> {
        let mut pids = BTreeSet::new();
        for win in app.webview_windows().into_values() {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let res = win.with_webview(move |wv| {
                let mut found = Vec::with_capacity(4);
                let webview = wv.inner().cast::<AnyObject>();
                if let Some(pid) = try_pid!(webview, _webProcessIdentifier) {
                    found.push(pid);
                }
                if let Some(pid) = try_pid!(webview, _gpuProcessIdentifier) {
                    found.push(pid);
                }
                if let Some(pid) = try_pid!(webview, _networkProcessIdentifier) {
                    found.push(pid);
                }
                let config = try_obj!(webview, configuration);
                let pool = try_obj!(config, processPool);
                if let Some(pid) = try_pid!(pool, _gpuProcessIdentifier) {
                    found.push(pid);
                }
                if let Some(pid) = try_pid!(pool, _networkProcessIdentifier) {
                    found.push(pid);
                }
                let store = try_obj!(config, websiteDataStore);
                if let Some(pid) = try_pid!(store, _networkProcessIdentifier) {
                    found.push(pid);
                }
                let _ = tx.send(found);
            });
            if res.is_ok()
                && let Ok(Ok(found)) = tokio::time::timeout(Duration::from_millis(250), rx).await
            {
                pids.extend(found);
            }
        }
        pids
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::{BTreeSet, HashMap, VecDeque};

    pub(super) async fn discover_webview_pids(_app: &tauri::AppHandle) -> BTreeSet<u32> {
        let root_pid = std::process::id();
        tokio::task::spawn_blocking(move || {
            let mut children_by_ppid: HashMap<u32, Vec<u32>> = HashMap::new();
            let Ok(entries) = std::fs::read_dir("/proc") else {
                return BTreeSet::new();
            };
            for entry in entries.filter_map(Result::ok) {
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|s| s.parse::<u32>().ok())
                else {
                    continue;
                };
                let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                    continue;
                };
                let Some(after_comm) = stat.rsplit_once(')').map(|(_, rest)| rest) else {
                    continue;
                };
                // After `)`, field 0 is state and field 1 is ppid.
                if let Some(ppid) = after_comm
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<u32>().ok())
                {
                    children_by_ppid.entry(ppid).or_default().push(pid);
                }
            }
            let mut webview_pids = BTreeSet::new();
            let mut queue = VecDeque::from([root_pid]);
            let mut visited = BTreeSet::from([root_pid]);
            while let Some(cur) = queue.pop_front() {
                if let Some(kids) = children_by_ppid.get(&cur) {
                    for &kid in kids {
                        if !visited.insert(kid) {
                            continue;
                        }
                        if let Ok(comm) = std::fs::read_to_string(format!("/proc/{kid}/comm"))
                            && comm.trim().starts_with("WebKit")
                        {
                            webview_pids.insert(kid);
                        }
                        queue.push_back(kid);
                    }
                }
            }
            webview_pids
        })
        .await
        .unwrap_or_default()
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::collections::{BTreeSet, HashMap, VecDeque};
    use std::ffi::c_void;
    use std::time::Duration;

    use tauri::Manager;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    fn expand_process_tree(roots: Vec<u32>) -> BTreeSet<u32> {
        let mut out: BTreeSet<u32> = roots.iter().copied().filter(|&p| p > 0).collect();
        if out.is_empty() {
            return out;
        }
        // SAFETY: `CreateToolhelp32Snapshot` returns either `INVALID_HANDLE_VALUE` or
        // an owned snapshot handle closed before returning.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut children_by_ppid: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut entry = ProcessEntry32W {
            dw_size: u32::try_from(std::mem::size_of::<ProcessEntry32W>()).unwrap_or(0),
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        };
        // SAFETY: `snap` is valid and `entry.dw_size` is initialized to the struct size.
        if unsafe { Process32FirstW(snap, &raw mut entry) } != 0 {
            loop {
                children_by_ppid
                    .entry(entry.th32_parent_process_id)
                    .or_default()
                    .push(entry.th32_process_id);
                // SAFETY: `snap` is valid and `entry.dw_size` remains initialized.
                if unsafe { Process32NextW(snap, &raw mut entry) } == 0 {
                    break;
                }
            }
        }
        // SAFETY: `snap` is a valid non-null handle from `CreateToolhelp32Snapshot`.
        unsafe {
            let _ = CloseHandle(snap);
        }
        let mut queue: VecDeque<u32> = out.iter().copied().collect();
        while let Some(cur) = queue.pop_front() {
            if let Some(kids) = children_by_ppid.get(&cur) {
                for &kid in kids {
                    if out.insert(kid) {
                        queue.push_back(kid);
                    }
                }
            }
        }
        out
    }

    pub(super) async fn discover_webview_pids(app: &tauri::AppHandle) -> BTreeSet<u32> {
        let mut roots = Vec::new();
        for win in app.webview_windows().into_values() {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let res = win.with_webview(move |wv| {
                let mut pid: u32 = 0;
                // SAFETY: `wv.controller()` is a live `ICoreWebView2Controller` on the
                // WebView2 UI thread for the duration of `with_webview`.
                if let Ok(core) = unsafe { wv.controller().CoreWebView2() } {
                    // SAFETY: `core` is a valid `ICoreWebView2` and `pid` is a valid out-pointer.
                    let _ = unsafe { core.BrowserProcessId(&mut pid) };
                }
                let _ = tx.send(pid);
            });
            if res.is_ok()
                && let Ok(Ok(pid)) = tokio::time::timeout(Duration::from_millis(250), rx).await
                && pid > 0
            {
                roots.push(pid);
            }
        }
        if roots.is_empty() {
            return BTreeSet::new();
        }
        tokio::task::spawn_blocking(move || expand_process_tree(roots))
            .await
            .unwrap_or_default()
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod platform {
    use std::collections::BTreeSet;

    pub(super) async fn discover_webview_pids(_app: &tauri::AppHandle) -> BTreeSet<u32> {
        BTreeSet::new()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn proc_sample(pid: u32, mem: u64, cpu: u64) -> ProcessResourceStats {
        ProcessResourceStats {
            pid,
            memory_bytes: mem,
            cpu_time_us: cpu,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn webview_pid_cache_reuses_within_ttl_and_invalidates_on_pid_exit() {
        let cache = WebviewPidCache::default();
        let discover_calls = Arc::new(AtomicUsize::new(0));
        let t0 = Instant::now();

        let live_v1 = HashMap::from([
            (101u32, proc_sample(101, 100, 10)),
            (102u32, proc_sample(102, 200, 20)),
        ]);

        // Tick 1 (cold): runs discovery once and caches {101, 102}.
        let calls = Arc::clone(&discover_calls);
        let first = cache
            .collect_with(
                t0,
                999,
                || async move {
                    calls.fetch_add(1, Ordering::Relaxed);
                    BTreeSet::from([101, 102, 999])
                },
                |pids| {
                    let table = live_v1.clone();
                    async move { sum_helper_pids_with(&pids, 999, |p| table.get(&p).cloned()) }
                },
            )
            .await;
        assert_eq!(discover_calls.load(Ordering::Relaxed), 1);
        assert_eq!(first.memory_bytes, 300);
        assert_eq!(first.cpu_time_us, 30);
        assert_eq!(first.process_count, 2);

        // Tick 2 (within TTL, all PIDs alive): skips discovery completely.
        let calls = Arc::clone(&discover_calls);
        let second = cache
            .collect_with(
                t0 + Duration::from_secs(2),
                999,
                || async move {
                    calls.fetch_add(1, Ordering::Relaxed);
                    BTreeSet::new()
                },
                |pids| {
                    let table = live_v1.clone();
                    async move { sum_helper_pids_with(&pids, 999, |p| table.get(&p).cloned()) }
                },
            )
            .await;
        assert_eq!(discover_calls.load(Ordering::Relaxed), 1);
        assert_eq!(second.memory_bytes, 300);
        assert_eq!(second.process_count, 2);

        // Tick 3 (within TTL, PID 102 exited -> returns None): immediately invalidates and rediscovers {101, 103}.
        let live_v2 = HashMap::from([
            (101u32, proc_sample(101, 100, 15)),
            (103u32, proc_sample(103, 400, 40)),
        ]);
        let calls = Arc::clone(&discover_calls);
        let third = cache
            .collect_with(
                t0 + Duration::from_secs(3),
                999,
                || async move {
                    calls.fetch_add(1, Ordering::Relaxed);
                    BTreeSet::from([101, 103])
                },
                |pids| {
                    let table = live_v2.clone();
                    async move { sum_helper_pids_with(&pids, 999, |p| table.get(&p).cloned()) }
                },
            )
            .await;
        assert_eq!(discover_calls.load(Ordering::Relaxed), 2);
        assert_eq!(third.memory_bytes, 500);
        assert_eq!(third.cpu_time_us, 55);
        assert_eq!(third.process_count, 2);

        // Tick 4 (after TTL expires): runs discovery again.
        let calls = Arc::clone(&discover_calls);
        let fourth = cache
            .collect_with(
                t0 + Duration::from_secs(9),
                999,
                || async move {
                    calls.fetch_add(1, Ordering::Relaxed);
                    BTreeSet::from([101, 103])
                },
                |pids| {
                    let table = live_v2.clone();
                    async move { sum_helper_pids_with(&pids, 999, |p| table.get(&p).cloned()) }
                },
            )
            .await;
        assert_eq!(discover_calls.load(Ordering::Relaxed), 3);
        assert_eq!(fourth.memory_bytes, 500);
    }
}
