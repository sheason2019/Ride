//! Canonical SPDX standard open-source license texts bundled for offline
//! display in the About page and `ride about --text`.

/// Returns the canonical standard license text for an atomic SPDX identifier.
pub fn standard_license_text(spdx_id: &str) -> Option<&'static str> {
    match spdx_id {
        "MIT" => Some(include_str!("licenses/MIT.txt")),
        "Apache-2.0" => Some(include_str!("licenses/Apache-2.0.txt")),
        "BSD-2-Clause" => Some(include_str!("licenses/BSD-2-Clause.txt")),
        "BSD-3-Clause" => Some(include_str!("licenses/BSD-3-Clause.txt")),
        "ISC" => Some(include_str!("licenses/ISC.txt")),
        "MPL-2.0" => Some(include_str!("licenses/MPL-2.0.txt")),
        "Zlib" => Some(include_str!("licenses/Zlib.txt")),
        "Unicode-3.0" => Some(include_str!("licenses/Unicode-3.0.txt")),
        "0BSD" => Some(include_str!("licenses/0BSD.txt")),
        "BSL-1.0" => Some(include_str!("licenses/BSL-1.0.txt")),
        "CC0-1.0" => Some(include_str!("licenses/CC0-1.0.txt")),
        "Unlicense" => Some(include_str!("licenses/Unlicense.txt")),
        _ => None,
    }
}
