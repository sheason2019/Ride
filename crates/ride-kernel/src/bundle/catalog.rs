//! External, overridable bundle catalog and short-name alias resolution.
//!
//! `ride-kernel` stays completely bundle-agnostic: shells pass their optional
//! external default JSON (`config/bundle-catalog.default.json`), and operators
//! or users may override `bundle_catalog` / `bundle_aliases` in `<home>/config.json`,
//! `<home>/bundle-catalog.json`, or `RIDE_BUNDLE_CATALOG` / `RIDE_BUNDLE_ALIASES`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host::RidePaths;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleCatalogEntry {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub reference: String,
    #[serde(default)]
    pub official: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleCatalogConfig {
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    #[serde(default)]
    pub catalog: Vec<BundleCatalogEntry>,
}

impl BundleCatalogConfig {
    fn apply_layer(&mut self, next: BundleCatalogConfig) {
        for (k, v) in next.aliases {
            let key = k.trim().to_string();
            let val = v.trim().to_string();
            if !key.is_empty() && !val.is_empty() {
                self.aliases.insert(key, val);
            }
        }
        if !next.catalog.is_empty() {
            self.catalog = next.catalog;
        }
    }
}

fn parse_catalog_str(raw: &str) -> Option<BundleCatalogConfig> {
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim();
    if stripped.is_empty() {
        return None;
    }
    if stripped.starts_with('[') {
        let catalog: Vec<BundleCatalogEntry> = serde_json::from_str(stripped).ok()?;
        return Some(BundleCatalogConfig {
            aliases: BTreeMap::new(),
            catalog,
        });
    }
    serde_json::from_str::<BundleCatalogConfig>(stripped).ok()
}

/// Load catalog & alias mappings in precedence order (lowest to highest):
/// 1. `shell_default_json` (optional shell-supplied default config)
/// 2. `<home>/bundle-catalog.json`
/// 3. `<home>/config.json` (`bundle_aliases` and `bundle_catalog` keys)
/// 4. `RIDE_BUNDLE_CATALOG` (file path or inline JSON) & `RIDE_BUNDLE_ALIASES` (`k=v,...`)
pub fn load_catalog(paths: &RidePaths, shell_default_json: Option<&str>) -> BundleCatalogConfig {
    let mut cfg = BundleCatalogConfig::default();

    if let Some(raw) = shell_default_json
        && let Some(layer) = parse_catalog_str(raw)
    {
        cfg.apply_layer(layer);
    }

    let disk_catalog = paths.root().join("bundle-catalog.json");
    if let Ok(raw) = std::fs::read_to_string(&disk_catalog)
        && let Some(layer) = parse_catalog_str(&raw)
    {
        cfg.apply_layer(layer);
    }

    if let Ok(raw) = std::fs::read_to_string(paths.config()) {
        let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(stripped) {
            if let Some(aliases_val) = obj.get("bundle_aliases")
                && let Ok(aliases) =
                    serde_json::from_value::<BTreeMap<String, String>>(aliases_val.clone())
            {
                cfg.apply_layer(BundleCatalogConfig {
                    aliases,
                    catalog: Vec::new(),
                });
            }
            if let Some(catalog_val) = obj.get("bundle_catalog")
                && let Ok(catalog) =
                    serde_json::from_value::<Vec<BundleCatalogEntry>>(catalog_val.clone())
            {
                cfg.apply_layer(BundleCatalogConfig {
                    aliases: BTreeMap::new(),
                    catalog,
                });
            }
        }
    }

    if let Ok(env_cat) = std::env::var("RIDE_BUNDLE_CATALOG") {
        let trimmed = env_cat.trim();
        if !trimmed.is_empty() {
            let content = if trimmed.starts_with('{') || trimmed.starts_with('[') {
                Some(trimmed.to_string())
            } else {
                std::fs::read_to_string(trimmed).ok()
            };
            if let Some(raw) = content
                && let Some(layer) = parse_catalog_str(&raw)
            {
                cfg.apply_layer(layer);
            }
        }
    }

    if let Ok(env_aliases) = std::env::var("RIDE_BUNDLE_ALIASES") {
        let mut aliases = BTreeMap::new();
        for pair in env_aliases.split(',') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            if !k.is_empty() && !v.is_empty() {
                aliases.insert(k.to_string(), v.to_string());
            }
        }
        if !aliases.is_empty() {
            cfg.apply_layer(BundleCatalogConfig {
                aliases,
                catalog: Vec::new(),
            });
        }
    }

    cfg
}

fn lookup_base_alias<'a>(key: &str, cfg: &'a BundleCatalogConfig) -> Option<&'a str> {
    if let Some(target) = cfg.aliases.get(key) {
        return Some(target.as_str());
    }
    cfg.catalog
        .iter()
        .find(|entry| entry.id == key)
        .map(|entry| entry.reference.as_str())
}

fn strip_ref_tag_or_digest(base: &str) -> &str {
    let without_digest = base.split_once('@').map_or(base, |(b, _)| b);
    if let Some((prefix, tail)) = without_digest.rsplit_once(':')
        && !tail.contains('/')
    {
        return prefix;
    }
    without_digest
}

/// Resolve a short alias (e.g. `demo`, `demo:0.2.0`, `demo@nightly`) against
/// `cfg`. Returns the trimmed input unchanged if no alias matches.
pub fn resolve_bundle_alias(spec: &str, cfg: &BundleCatalogConfig) -> String {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(target) = lookup_base_alias(trimmed, cfg) {
        return target.to_string();
    }
    if let Some((base, digest)) = trimmed.split_once("@sha256:")
        && let Some(target) = lookup_base_alias(base.trim(), cfg)
    {
        return format!("{}@sha256:{}", strip_ref_tag_or_digest(target), digest);
    }
    if let Some((base, tag)) = trimmed.split_once('@').or_else(|| trimmed.split_once(':'))
        && !tag.is_empty()
        && !tag.contains('/')
        && let Some(target) = lookup_base_alias(base.trim(), cfg)
    {
        return format!("{}:{}", strip_ref_tag_or_digest(target), tag);
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_shell_defaults_and_applies_config_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = RidePaths::new(tmp.path());
        let shell_default = r#"{
            "aliases": { "demo": "ghcr.io/example/demo" },
            "catalog": [{
                "id": "demo",
                "title": "Demo Bundle",
                "description": "Default entry",
                "reference": "ghcr.io/example/demo",
                "official": true
            }]
        }"#;

        let initial = load_catalog(&paths, Some(shell_default));
        assert_eq!(
            resolve_bundle_alias("demo", &initial),
            "ghcr.io/example/demo"
        );
        assert_eq!(
            resolve_bundle_alias("demo:0.2.0", &initial),
            "ghcr.io/example/demo:0.2.0"
        );
        assert_eq!(
            resolve_bundle_alias("demo@nightly", &initial),
            "ghcr.io/example/demo:nightly"
        );
        assert_eq!(
            resolve_bundle_alias("ghcr.io/other/pkg", &initial),
            "ghcr.io/other/pkg"
        );

        std::fs::write(
            paths.config(),
            r#"{
                "bundle_aliases": { "demo": "mirror.local/example/demo:stable" },
                "bundle_catalog": [{
                    "id": "custom",
                    "title": "Custom Pack",
                    "reference": "mirror.local/custom/pack",
                    "official": false
                }]
            }"#,
        )
        .unwrap();

        let overridden = load_catalog(&paths, Some(shell_default));
        assert_eq!(
            resolve_bundle_alias("demo", &overridden),
            "mirror.local/example/demo:stable"
        );
        assert_eq!(
            resolve_bundle_alias("demo:0.3.0", &overridden),
            "mirror.local/example/demo:0.3.0"
        );
        assert_eq!(
            resolve_bundle_alias("custom", &overridden),
            "mirror.local/custom/pack"
        );
        assert_eq!(overridden.catalog.len(), 1);
        assert_eq!(overridden.catalog[0].id, "custom");
    }
}
