//! Process `stderr` redirection guard for raw/alternate-screen TUI sessions.
//!
//! While a TUI owns the controlling terminal, in-process embedded daemons,
//! WASI modules, and host warnings must not write to the TTY's `stderr` file
//! descriptor. Redirecting `STDERR_FILENO` to `<home>/logs/tui.log` keeps
//! diagnostics intact on disk and restores the original descriptor on exit or
//! panic.

use std::path::Path;

/// RAII guard that redirects process `stderr` to a log file while alive.
pub struct StderrRedirect {
    active: bool,
}

impl StderrRedirect {
    /// Redirects `stderr` to `path` (creating parent directories as needed),
    /// falling back to `/dev/null` if `path` cannot be opened.
    pub fn to_file(path: &Path) -> Self {
        Self::install(path);
        Self { active: true }
    }

    /// Installs the process-wide `stderr` redirect if not already active.
    pub fn install(path: &Path) {
        #[cfg(unix)]
        let _ = unix::install_stderr(path);
        #[cfg(not(unix))]
        let _ = path;
    }

    /// Restores the original `stderr` file descriptor if currently redirected.
    pub fn restore(&mut self) {
        if self.active {
            self.active = false;
            Self::restore_global();
        }
    }

    /// Releases this guard without restoring `stderr`, leaving redirection
    /// active until process exit or [`StderrRedirect::restore_global`].
    pub fn disarm(&mut self) {
        self.active = false;
    }

    /// Restores the process-wide `stderr` file descriptor if redirected.
    pub fn restore_global() {
        #[cfg(unix)]
        unix::restore_stderr();
    }
}

impl Drop for StderrRedirect {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(unix)]
mod unix {
    use std::fs::OpenOptions;
    use std::os::fd::{AsRawFd, RawFd};
    use std::path::Path;
    use std::sync::Mutex;

    static SAVED_STDERR: Mutex<Option<RawFd>> = Mutex::new(None);

    pub(super) fn redirect_fd_to_file(target_fd: RawFd, path: &Path) -> std::io::Result<RawFd> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .or_else(|_| OpenOptions::new().write(true).open("/dev/null"))?;
        // SAFETY: `target_fd` is a valid open descriptor in this process and
        // `F_DUPFD_CLOEXEC` creates an independent close-on-exec duplicate.
        let saved = unsafe { libc::fcntl(target_fd, libc::F_DUPFD_CLOEXEC, 0) };
        if saved < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `file` and `target_fd` are valid open descriptors; `dup2`
        // atomically points `target_fd` at `file`.
        let rc = unsafe { libc::dup2(file.as_raw_fd(), target_fd) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            // SAFETY: `saved` was returned by `fcntl` above and is not closed yet.
            unsafe { libc::close(saved) };
            return Err(err);
        }
        Ok(saved)
    }

    pub(super) fn restore_fd(target_fd: RawFd, saved_fd: RawFd) {
        // SAFETY: `saved_fd` is a valid duplicated descriptor and `target_fd`
        // is the target descriptor to restore; `close` releases `saved_fd` once.
        unsafe {
            let _ = libc::dup2(saved_fd, target_fd);
            let _ = libc::close(saved_fd);
        }
    }

    pub(super) fn install_stderr(path: &Path) -> std::io::Result<()> {
        let mut guard = SAVED_STDERR.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return Ok(());
        }
        let saved = redirect_fd_to_file(libc::STDERR_FILENO, path)?;
        *guard = Some(saved);
        Ok(())
    }

    pub(super) fn restore_stderr() {
        let saved = SAVED_STDERR
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(fd) = saved {
            restore_fd(libc::STDERR_FILENO, fd);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::{Read, Write};
        use std::os::fd::FromRawFd;

        #[test]
        fn fd_redirect_routes_writes_to_log_and_restores_original_stream() {
            let mut fds = [0 as RawFd; 2];
            // SAFETY: `fds` is a valid 2-element array for `pipe`.
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            // SAFETY: `fds[0]` is a newly created pipe read end owned by `reader`.
            let mut reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
            let target_fd = fds[1];

            let dir = tempfile::tempdir().expect("temp dir");
            let log_path = dir.path().join("logs/tui.log");

            let write_str = |fd: RawFd, text: &str| {
                // SAFETY: `fd` is open and `text` points to `text.len()` valid bytes.
                let n = unsafe { libc::write(fd, text.as_ptr().cast(), text.len()) };
                assert_eq!(n, text.len() as isize);
            };

            write_str(target_fd, "before\n");
            let saved = redirect_fd_to_file(target_fd, &log_path).expect("redirect");
            write_str(
                target_fd,
                "sources: init config load failed, deferring reconcile\n",
            );
            restore_fd(target_fd, saved);
            write_str(target_fd, "after\n");

            // SAFETY: `target_fd` is still owned by this test and closed once here.
            unsafe { libc::close(target_fd) };

            let mut tty_output = String::new();
            reader.read_to_string(&mut tty_output).expect("read pipe");
            assert_eq!(tty_output, "before\nafter\n");

            let mut log_file = std::fs::File::open(&log_path).expect("open log");
            let mut logged = String::new();
            log_file.read_to_string(&mut logged).expect("read log");
            assert!(
                logged.contains("sources: init config load failed"),
                "expected stderr output in log file, got: {logged:?}"
            );
            let _ = writeln!(std::io::sink(), "checked");
        }

        #[test]
        fn child_inheriting_redirected_fd_writes_to_log_not_tty_pipe() {
            let mut fds = [0 as RawFd; 2];
            // SAFETY: `fds` is a valid 2-element array for `pipe`.
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            // SAFETY: `fds[0]` is a valid pipe read end owned by `reader`.
            let mut reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
            let target_fd = fds[1];

            let dir = tempfile::tempdir().expect("temp dir");
            let log_path = dir.path().join("logs/tui.log");
            let saved = redirect_fd_to_file(target_fd, &log_path).expect("redirect");

            // SAFETY: `target_fd` is open; `F_DUPFD_CLOEXEC` duplicates it,
            // and clearing FD_CLOEXEC gives `Command::stderr` an owned fd.
            let child_fd = unsafe { libc::fcntl(target_fd, libc::F_DUPFD_CLOEXEC, 0) };
            assert!(child_fd >= 0);
            // SAFETY: `child_fd` is newly created and owned exclusively here.
            let child_file = unsafe { std::fs::File::from_raw_fd(child_fd) };
            let status = std::process::Command::new("sh")
                .args(["-c", "printf 'child stderr line\\n' >&2"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::from(child_file))
                .status()
                .expect("spawn child");
            assert!(status.success());

            restore_fd(target_fd, saved);
            // SAFETY: `target_fd` is owned by this test and closed once here.
            unsafe { libc::close(target_fd) };

            let mut tty_output = String::new();
            reader.read_to_string(&mut tty_output).expect("read pipe");
            assert!(
                tty_output.is_empty(),
                "expected zero bytes on TTY pipe, got: {tty_output:?}"
            );

            let logged = std::fs::read_to_string(&log_path).expect("read log");
            assert!(
                logged.contains("child stderr line"),
                "expected child stderr in log file, got: {logged:?}"
            );
        }
    }
}
