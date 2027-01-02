use std::borrow::Cow;
use std::sync::{Arc, Mutex, OnceLock};

use tauri::utils::assets::{AssetKey, AssetsIter, CspHash};
#[cfg(any(target_os = "android", test))]
use tauri::utils::mime_type::MimeType;
use tauri::{Assets, Context, Wry};

struct SharedAssets(Arc<Box<dyn Assets<Wry>>>);

impl Assets<Wry> for SharedAssets {
    fn get(&self, key: &AssetKey) -> Option<Cow<'_, [u8]>> {
        self.0.get(key)
    }

    fn iter(&self) -> Box<AssetsIter<'_>> {
        self.0.iter()
    }

    fn csp_hashes(&self, html_path: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
        self.0.csp_hashes(html_path)
    }
}

struct PreparedTauriContext {
    flavor: ride_kernel::BuildFlavor,
    #[cfg(target_os = "android")]
    assets: Arc<Box<dyn Assets<Wry>>>,
    #[cfg(target_os = "android")]
    dev_url: Option<String>,
    #[cfg(target_os = "android")]
    csp: Option<String>,
    context: Mutex<Option<Context<Wry>>>,
}

static PREPARED_CONTEXT: OnceLock<PreparedTauriContext> = OnceLock::new();

fn prepared_context() -> &'static PreparedTauriContext {
    PREPARED_CONTEXT.get_or_init(|| {
        let mut ctx = tauri::generate_context!();
        #[cfg(target_os = "android")]
        let flavor = ride_kernel::host::android_package_name()
            .as_deref()
            .map(ride_kernel::BuildFlavor::from_tauri_identifier)
            .unwrap_or(ride_kernel::BUILD_FLAVOR);
        #[cfg(not(target_os = "android"))]
        let flavor = ride_kernel::BuildFlavor::from_tauri_identifier(&ctx.config().identifier);
        let placeholder: Box<dyn Assets<Wry>> = Box::new(EmptyAssets);
        let original = ctx.set_assets(placeholder);
        let shared = Arc::new(original);
        ctx.set_assets(Box::new(SharedAssets(Arc::clone(&shared))));
        #[cfg(target_os = "android")]
        let dev_url = if tauri::is_dev() {
            ctx.config().build.dev_url.as_ref().map(|u| u.to_string())
        } else {
            None
        };
        #[cfg(target_os = "android")]
        let csp = ctx
            .config()
            .app
            .security
            .csp
            .as_ref()
            .map(ToString::to_string);
        PreparedTauriContext {
            flavor,
            #[cfg(target_os = "android")]
            assets: shared,
            #[cfg(target_os = "android")]
            dev_url,
            #[cfg(target_os = "android")]
            csp,
            context: Mutex::new(Some(ctx)),
        }
    })
}

pub fn app_build_flavor() -> ride_kernel::BuildFlavor {
    prepared_context().flavor
}

struct EmptyAssets;

impl Assets<Wry> for EmptyAssets {
    fn get(&self, _key: &AssetKey) -> Option<Cow<'_, [u8]>> {
        None
    }

    fn iter(&self) -> Box<AssetsIter<'_>> {
        Box::new(std::iter::empty())
    }

    fn csp_hashes(&self, _html_path: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
        Box::new(std::iter::empty())
    }
}

pub fn take_tauri_context() -> Context<Wry> {
    prepared_context()
        .context
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .expect("tauri context taken more than once")
}

#[cfg(target_os = "android")]
pub fn shell_dev_url() -> Option<String> {
    prepared_context().dev_url.clone()
}

#[cfg(target_os = "android")]
pub fn shell_csp() -> Option<String> {
    prepared_context().csp.clone()
}

#[cfg(any(target_os = "android", test))]
fn lookup_asset_in(assets: &dyn Assets<Wry>, raw_path: &str) -> Option<(String, Vec<u8>)> {
    let without_query = raw_path
        .split('?')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("");
    let mut path = without_query.trim().to_string();
    if path.ends_with('/') {
        path.pop();
    }
    let normalized = path.strip_prefix('/').unwrap_or(&path);
    let base = if normalized.is_empty() {
        "index.html".to_string()
    } else {
        normalized.to_string()
    };

    let mut chosen = base.clone();
    let bytes = assets
        .get(&AssetKey::from(base.as_str()))
        .or_else(|| {
            let fallback = format!("{base}.html");
            let hit = assets.get(&AssetKey::from(fallback.as_str()));
            if hit.is_some() {
                chosen = fallback;
            }
            hit
        })
        .or_else(|| {
            let fallback = format!("{base}/index.html");
            let hit = assets.get(&AssetKey::from(fallback.as_str()));
            if hit.is_some() {
                chosen = fallback;
            }
            hit
        })
        .or_else(|| {
            let fallback = "index.html".to_string();
            let hit = assets.get(&AssetKey::from(fallback.as_str()));
            if hit.is_some() {
                chosen = fallback;
            }
            hit
        })?;

    let data = bytes.into_owned();
    let mime = MimeType::parse(&data, &chosen);
    Some((mime, data))
}

#[cfg(target_os = "android")]
pub fn read_embedded_shell_asset(raw_path: &str) -> Option<(String, Vec<u8>)> {
    let prepared = prepared_context();
    lookup_asset_in(prepared.assets.as_ref().as_ref(), raw_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct MapAssets(BTreeMap<String, Vec<u8>>);

    impl Assets<Wry> for MapAssets {
        fn get(&self, key: &AssetKey) -> Option<Cow<'_, [u8]>> {
            self.0
                .get(key.as_ref())
                .map(|v| Cow::Borrowed(v.as_slice()))
        }

        fn iter(&self) -> Box<AssetsIter<'_>> {
            Box::new(std::iter::empty())
        }

        fn csp_hashes(&self, _html_path: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
            Box::new(std::iter::empty())
        }
    }

    #[test]
    fn lookup_asset_normalizes_and_falls_back_to_index_html() {
        let mut map = BTreeMap::new();
        map.insert(
            "/index.html".to_string(),
            b"<!doctype html><html></html>".to_vec(),
        );
        map.insert("/assets/app.js".to_string(), b"console.log('hi');".to_vec());
        let assets = MapAssets(map);

        let (mime_root, body_root) = lookup_asset_in(&assets, "/").expect("root index");
        assert!(mime_root.starts_with("text/html"));
        assert!(body_root.starts_with(b"<!doctype html>"));

        let (mime_js, body_js) =
            lookup_asset_in(&assets, "/assets/app.js?v=1#hash").expect("js asset");
        assert!(mime_js.contains("javascript"));
        assert_eq!(body_js, b"console.log('hi');");

        let (mime_spa, _) = lookup_asset_in(&assets, "/m/ride-std-chat/").expect("spa fallback");
        assert!(mime_spa.starts_with("text/html"));
    }
}
