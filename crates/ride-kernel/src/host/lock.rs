//! The `flock` that makes one home serve one daemon: whoever holds
//! `<home>/daemon.lock` is the daemon, and everyone else is refused.
//!
//! `flock` is advisory and process-wide, which is exactly the guarantee
//! wanted here: a second `ride daemon` on the same home exits with "already
//! running" instead of fighting the first over the engine and the port.

use fs2::FileExt;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;

pub fn acquire_exclusive_lock(lock_path: &Path) -> std::io::Result<Result<File, ()>> {
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Ok(file)),
        Err(err) if is_locked_error(&err) => Ok(Err(())),
        Err(err) => Err(err),
    }
}

pub fn is_file_locked(lock_path: &Path) -> bool {
    let Ok(file) = File::open(lock_path) else {
        return false;
    };
    matches!(FileExt::try_lock_shared(&file), Err(e) if is_locked_error(&e))
}

fn is_locked_error(err: &std::io::Error) -> bool {
    if err.kind() == ErrorKind::WouldBlock {
        return true;
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(33)
    }
    #[cfg(not(windows))]
    {
        false
    }
}
