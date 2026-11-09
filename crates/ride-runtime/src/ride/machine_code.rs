//! A machine's own code: what the system says this machine is.
//!
//! Each system keeps one identifier that outlives every process and every
//! restart, and that is what a machine answers to here:
//!
//! - macOS: `IOPlatformUUID`, the hardware's own.
//! - Windows: `MachineGuid`, written when the system was installed.
//! - Linux: `/etc/machine-id`, or the older D-Bus file that holds the same.
//!
//! A system that keeps none — Android and iOS keep no identifier a process
//! may read, and neither does a browser — has no code, and a process without
//! one is not a dispatch client: it has no machine to be called on, so it is
//! served the way a web page is, as a viewer of what others run.
//!
//! The code is short so a call can be written by hand: the identifier is
//! hashed and the first six characters are kept. Two machines that report the
//! same identifier — a disk imaged onto another machine reports the same one —
//! would share a code, which is why a call names a connection's random id as
//! well, and the two together name one running client.

#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::Command;

/// How many characters of the hashed identifier a code keeps.
const CODE_CHARS: usize = 6;

/// This machine's code, or `None` when the system keeps none a process may
/// read.
pub fn machine_code() -> Option<String> {
    identifier().map(|identifier| shorten(&identifier))
}

/// This machine's code, with the system and architecture beside it, as a
/// machine is shown in a list: `mq7f3a (linux, x86_64)`.
pub fn machine_label() -> Option<String> {
    let code = machine_code()?;
    Some(format!(
        "{code} ({}, {})",
        std::env::consts::OS,
        std::env::consts::ARCH
    ))
}

/// The identifier this system keeps, as it keeps it.
fn identifier() -> Option<String> {
    keep(platform_identifier()?)
}

/// `raw` as an identifier, or none when it names nothing: the rule
/// [`identifier`] applies, on its own so it can be read without a system.
fn keep(raw: String) -> Option<String> {
    let trimmed = raw.trim();
    // A system that keeps an identifier but has none set reports zeros or
    // nothing at all, which names no machine.
    if trimmed.is_empty() || trimmed.chars().all(|ch| ch == '0' || ch == '-') {
        return None;
    }
    Some(trimmed.to_string())
}

/// Whether `raw` reads as no identifier at all.
#[cfg(test)]
fn reads_as_none(raw: &str) -> bool {
    keep(raw.to_string()).is_none()
}

#[cfg(target_os = "macos")]
fn platform_identifier() -> Option<String> {
    // The hardware's UUID, as the I/O registry knows it.
    let output = Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().find(|line| line.contains("IOPlatformUUID"))?;
    let (_, value) = line.split_once('=')?;
    Some(value.replace(['"', ' '], ""))
}

#[cfg(target_os = "windows")]
fn platform_identifier() -> Option<String> {
    // `MachineGuid`, written when the system was installed and kept since.
    let output = Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().find(|line| line.contains("MachineGuid"))?;
    // The value is the last column of its row.
    Some(line.split_whitespace().last()?.to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_identifier() -> Option<String> {
    // `/etc/machine-id` is the system's own; the D-Bus file predates it and
    // holds the same value where the newer file is not there.
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
}

/// `identifier` cut to the characters a call carries: a hash of it, so a
/// system that reports a long identifier still answers to a short code, and
/// six characters, which is what a person can read and write.
fn shorten(identifier: &str) -> String {
    let digest = format!("{:032x}", fold_of(identifier.as_bytes()));
    let code: String = digest.chars().take(CODE_CHARS).collect();
    if code.is_empty() {
        identifier.chars().take(CODE_CHARS).collect()
    } else {
        code
    }
}

/// `bytes` folded to 128 bits by FNV-1a.
///
/// A cryptographic digest is not needed: the code tells the machines one
/// workspace sees apart, and a collision costs a second connection, not a
/// call that runs in the wrong place — the connection's random id is what a
/// call is placed on.
fn fold_of(bytes: &[u8]) -> u128 {
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for byte in bytes {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A code is short, lowercase, and the same for the same identifier.
    #[test]
    fn a_code_is_short_and_stable() {
        let code = shorten("fe10d6b334c24defa0cae16b66ad2fed");
        assert_eq!(code.len(), CODE_CHARS);
        assert!(code.chars().all(|ch| ch.is_ascii_hexdigit()), "{code}");
        assert_eq!(code, shorten("fe10d6b334c24defa0cae16b66ad2fed"));
    }

    /// Two machines' identifiers do not fold to one code: the point of the
    /// code is to tell them apart in what a person reads.
    #[test]
    fn two_identifiers_fold_apart() {
        let one = shorten("fe10d6b334c24defa0cae16b66ad2fed");
        let other = shorten("0d4f2a1c99be4e7f8a3c5d6e7f8091a2");
        assert_ne!(one, other, "{one} and {other}");
    }

    /// Zeros and blank text name no machine, whatever the platform reports:
    /// a system that keeps an identifier but has none set is one of them.
    #[test]
    fn a_blank_or_zero_identifier_names_no_machine() {
        assert!(reads_as_none(""));
        assert!(reads_as_none("   "));
        assert!(reads_as_none("00000000-0000-0000-0000-000000000000"));
        assert!(!reads_as_none("fe10d6b334c24defa0cae16b66ad2fed"));
    }
}
