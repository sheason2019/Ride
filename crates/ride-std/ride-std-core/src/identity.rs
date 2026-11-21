//! The machine identity a wasm instance carries: the connect id, the machine
//! code, and the host platform it was told about. One copy per instance —
//! the daemon's machine module and a client's each learn their own from
//! `sys::env` — with the pure mapping (`shorten`) shared here.

use std::sync::{OnceLock, RwLock};

pub const CONNECT_ID_HEADER: &str = "x-ride-connect-id";
const CONNECT_ID_CHARS: usize = 8;
const MACHINE_CODE_CHARS: usize = 6;

static CONNECT_ID: RwLock<Option<String>> = RwLock::new(None);

pub fn set_connect_id(id: String) {
    if !id.is_empty() {
        *CONNECT_ID.write().unwrap_or_else(|e| e.into_inner()) = Some(id);
    }
}

pub fn connect_id() -> String {
    CONNECT_ID
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(draw_connect_id)
}

pub fn draw_connect_id() -> String {
    uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(CONNECT_ID_CHARS)
        .collect()
}

static DECLARED: OnceLock<String> = OnceLock::new();
static HOST_PLATFORM: RwLock<Option<(String, String)>> = RwLock::new(None);
static HOST_CWD: RwLock<Option<String>> = RwLock::new(None);
static MACHINE_CODE: RwLock<Option<String>> = RwLock::new(None);

pub fn set_host_identity(code: String, os: String, arch: String) {
    if !code.is_empty() {
        *MACHINE_CODE.write().unwrap_or_else(|e| e.into_inner()) = Some(code);
    }
    *HOST_PLATFORM.write().unwrap_or_else(|e| e.into_inner()) = Some((os, arch));
}

pub fn set_host_env(code: String, cwd: String, os: String, arch: String, connect: String) {
    set_host_identity(code, os, arch);
    set_connect_id(connect);
    if !cwd.is_empty() {
        *HOST_CWD.write().unwrap_or_else(|e| e.into_inner()) = Some(cwd);
    }
}

pub fn host_cwd() -> String {
    if let Some(cwd) = HOST_CWD.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return cwd;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::current_dir()
            .ok()
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    }
    #[cfg(target_arch = "wasm32")]
    {
        String::new()
    }
}

pub fn host_os_arch() -> (String, String) {
    if let Some(pair) = HOST_PLATFORM
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return pair;
    }
    (std::env::consts::OS.into(), std::env::consts::ARCH.into())
}

pub fn machine_code() -> String {
    if let Some(code) = MACHINE_CODE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return code;
    }
    let resolved = DECLARED.get().map(|d| shorten(d)).unwrap_or_default();
    *MACHINE_CODE.write().unwrap_or_else(|e| e.into_inner()) = Some(resolved.clone());
    resolved
}

pub fn declare_machine(identifier: impl Into<String>) {
    let identifier = identifier.into().trim().to_string();
    if !identifier.is_empty() {
        let code = shorten(&identifier);
        let _ = DECLARED.set(identifier);
        *MACHINE_CODE.write().unwrap_or_else(|e| e.into_inner()) = Some(code);
    }
}

/// The machine code of an identifier: a short hash, stable across processes.
pub fn shorten(identifier: &str) -> String {
    if identifier.is_empty() {
        return String::new();
    }
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for byte in identifier.as_bytes() {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    format!("{hash:032x}")
        .chars()
        .take(MACHINE_CODE_CHARS)
        .collect()
}
