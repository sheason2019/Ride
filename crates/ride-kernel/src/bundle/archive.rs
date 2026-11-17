//! Unpacking a code bundle's zip.
//!
//! What arrives is one zip holding `bundle.json` at its root plus the `*.wasm`
//! files that manifest names (and, optionally, whatever else it references).
//! This module is the only place that decides an entry may be written down, so
//! it is where the caps and the path rules live:
//!
//! * [`MAX_BUNDLE_ENTRIES`] bounds the entry count and
//!   [`MAX_BUNDLE_ARTIFACT_BYTES`] the sum of what they decompress to, so a
//!   zip that claims to hold a petabyte is refused before anything is read.
//! * Every path must be relative, may not step out with `..`, and may not
//!   carry a drive or a backslash. The check is [`safe_relative`], the same
//!   rules ride-std applies to agent media — repeated rather than shared
//!   because the two crates do not depend on each other.
//! * A zip carrying `manifest.json` with `"kind": "agent"` is an agent data
//!   bundle, which this daemon accepts at a different endpoint. Saying so
//!   plainly beats answering "no bundle.json" to someone who zipped the wrong
//!   directory.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::PathBuf;

use zip::ZipArchive;

/// The most files one bundle may hold. A code bundle is a manifest plus a
/// handful of wasm artifacts; the cap is what stops an archive of ten thousand
/// empty files from being unpacked one syscall at a time.
pub const MAX_BUNDLE_ENTRIES: usize = 1024;

/// The most bytes one bundle's entries may add up to. `ride-std`, the largest
/// artifact this daemon knows of, is 12 MB, so this leaves ten times the room
/// and still refuses a compression bomb.
pub const MAX_BUNDLE_ARTIFACT_BYTES: usize = 128 * 1024 * 1024;

/// The manifest every code bundle carries, at its root.
pub const MANIFEST: &str = "bundle.json";

/// The agent data bundle's manifest: present instead of `bundle.json` is how a
/// zip announces it went to the wrong endpoint.
const AGENT_MANIFEST: &str = "manifest.json";

/// One unpacked bundle: its manifest bytes and every other file by path.
#[derive(Debug)]
pub struct Unpacked {
    pub manifest: Vec<u8>,
    pub files: BTreeMap<String, Vec<u8>>,
}

/// Unpack `bytes` into memory, refusing anything that would escape the bundle
/// directory or blow the size caps.
pub fn unpack(bytes: &[u8]) -> Result<Unpacked, String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| format!("this is not a readable zip: {err}"))?;
    if archive.len() > MAX_BUNDLE_ENTRIES {
        return Err(format!(
            "the bundle holds {} entries, more than the {MAX_BUNDLE_ENTRIES} allowed",
            archive.len()
        ));
    }
    let mut manifest = None;
    let mut files = BTreeMap::new();
    let mut total = 0usize;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| format!("entry {index} of the bundle is unreadable: {err}"))?;
        // Directory entries carry no bytes; their contents arrive as their own
        // entries, so there is nothing to recreate.
        if entry.name().ends_with('/') {
            continue;
        }
        let name = entry.name().to_string();
        if name == AGENT_MANIFEST {
            return Err(
                "this is an agent data bundle, not a code bundle: install it where agents are imported"
                    .into(),
            );
        }
        safe_relative(&name)?;
        if files.contains_key(&name) || (name == MANIFEST && manifest.is_some()) {
            return Err(format!("the bundle repeats `{name}`"));
        }
        total = total
            .checked_add(entry.size() as usize)
            .ok_or_else(|| "the bundle is too large".to_string())?;
        if total > MAX_BUNDLE_ARTIFACT_BYTES {
            return Err(format!(
                "the bundle unpacks to more than the {MAX_BUNDLE_ARTIFACT_BYTES} bytes allowed"
            ));
        }
        let mut content = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut content)
            .map_err(|err| format!("reading `{name}` out of the bundle failed: {err}"))?;
        if name == MANIFEST {
            manifest = Some(content);
        } else {
            files.insert(name, content);
        }
    }
    let manifest = manifest.ok_or_else(|| {
        format!("this zip has no `{MANIFEST}` at its root, so it is not a code bundle")
    })?;
    Ok(Unpacked { manifest, files })
}

/// Whether `relative` is a path a bundle may contain: relative, inside the
/// bundle, no drive letter, no parent steps.
pub fn safe_relative(relative: &str) -> Result<PathBuf, String> {
    let relative = relative.trim().replace('\\', "/");
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\0') {
        return Err(format!(
            "`{relative}` must be a relative path inside the bundle"
        ));
    }
    let mut path = PathBuf::new();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err(format!("`{relative}` must stay inside the bundle"));
        }
        path.push(part);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .expect("zip entry");
            writer.write_all(bytes).expect("zip body");
        }
        writer.finish().expect("zip finishes").into_inner()
    }

    #[test]
    fn a_code_bundle_unpacks_to_its_manifest_and_files() {
        let bytes = zip_of(&[
            ("bundle.json", b"{\"name\":\"hello\"}"),
            ("hello.wasm", b"\0asm"),
            ("assets/note.txt", b"hi"),
        ]);
        let unpacked = unpack(&bytes).expect("a code bundle unpacks");
        assert_eq!(unpacked.manifest, b"{\"name\":\"hello\"}");
        assert_eq!(unpacked.files.len(), 2);
        assert_eq!(
            unpacked.files.get("assets/note.txt").map(Vec::as_slice),
            Some(&b"hi"[..])
        );
    }

    #[test]
    fn an_agent_data_bundle_is_named_as_such() {
        let bytes = zip_of(&[
            ("manifest.json", b"{\"kind\":\"agent\"}"),
            ("media/a.png", b"png"),
        ]);
        let err = unpack(&bytes).expect_err("an agent bundle is refused");
        assert!(err.contains("agent data bundle"), "{err}");
    }

    #[test]
    fn a_zip_without_a_manifest_is_refused() {
        let bytes = zip_of(&[("hello.wasm", b"\0asm")]);
        let err = unpack(&bytes).expect_err("no manifest");
        assert!(err.contains("no `bundle.json`"), "{err}");
    }

    #[test]
    fn a_path_that_steps_out_of_the_bundle_is_refused() {
        let bytes = zip_of(&[("bundle.json", b"{}"), ("../escape.wasm", b"\0asm")]);
        let err = unpack(&bytes).expect_err("`..` is refused");
        assert!(err.contains("stay inside the bundle"), "{err}");
        assert!(safe_relative("/etc/passwd").is_err());
        assert!(safe_relative("c:/windows").is_err());
        assert!(safe_relative("a//b").is_err());
        assert!(safe_relative("a/./b").is_err());
        assert!(safe_relative("a/b.wasm").is_ok());
    }

    #[test]
    fn a_repeated_entry_never_reaches_the_unpacker() {
        // `zip` refuses to write a duplicate name, and a hand-built archive
        // that has one fails to parse — so a repeat cannot displace a file
        // here. The check in `unpack` stays as the belt to that braces.
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("a.wasm", SimpleFileOptions::default())
            .expect("first entry");
        writer.write_all(b"1").expect("first body");
        assert!(
            writer
                .start_file("a.wasm", SimpleFileOptions::default())
                .is_err(),
            "the zip writer refuses a duplicate"
        );
    }

    #[test]
    fn an_artifact_past_the_cap_is_refused() {
        let big = vec![0u8; MAX_BUNDLE_ARTIFACT_BYTES + 1];
        let bytes = zip_of(&[("bundle.json", b"{}"), ("big.wasm", &big)]);
        let err = unpack(&bytes).expect_err("past the cap");
        assert!(err.contains("unpacks to more than"), "{err}");
    }
}
