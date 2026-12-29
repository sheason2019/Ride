//! Archive safety rules shared by every way a module artifact is unpacked:
//! the size caps an OCI layout, registry pull, or UI layer must stay within,
//! and the path whitelist deciding which entries may be written down.

use std::path::PathBuf;

/// The most bytes one module's files may add up to. `ride-std`, the largest
/// artifact this central knows of, is 12 MB, so this leaves ten times the room
/// and still refuses a compression bomb.
pub const MAX_MODULE_ARTIFACT_BYTES: usize = 128 * 1024 * 1024;

/// The manifest every OCI module package carries, at its root.
pub const MANIFEST: &str = "module.json";

/// Optional static license & third-party attribution manifest at the package root.
pub const LICENSE: &str = "license.json";

/// Whether `relative` is a path a module may contain: relative, inside the
/// module, no drive letter, no parent steps.
pub fn safe_relative(relative: &str) -> Result<PathBuf, String> {
    let relative = relative.trim().replace('\\', "/");
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\0') {
        return Err(format!(
            "`{relative}` must be a relative path inside the module"
        ));
    }
    let mut path = PathBuf::new();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err(format!("`{relative}` must stay inside the module"));
        }
        path.push(part);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_that_steps_out_of_the_module_is_refused() {
        let err = safe_relative("../escape.wasm").expect_err("`..` is refused");
        assert!(err.contains("stay inside the module"), "{err}");
        assert!(safe_relative("/etc/passwd").is_err());
        assert!(safe_relative("c:/windows").is_err());
        assert!(safe_relative("a//b").is_err());
        assert!(safe_relative("a/./b").is_err());
        assert!(safe_relative("a/b.wasm").is_ok());
    }
}
