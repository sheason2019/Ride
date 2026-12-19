use std::path::{Path, PathBuf};

use ride_kernel::bundle::BundleDirs;
use ride_kernel::wasm::ModuleManifest;
use ride_kernel::{RidePaths, SyncedModule};

use super::{
    allowed_origin, parse_scheme_target, resolve_confined_file, serve_file_with_range,
    status_response,
};
use tauri::http::{Request, Response, StatusCode};

pub fn build_l2_html_csp(storage_key: &str) -> String {
    let prefix = format!(
        "ride-mod://{storage_key}/ https://ride-mod.localhost/{storage_key}/ http://ride-mod.localhost/{storage_key}/"
    );
    let dev_ancestors = if cfg!(debug_assertions) {
        " http://localhost:1420 http://127.0.0.1:1420"
    } else {
        ""
    };
    format!(
        "default-src 'none'; \
         script-src {prefix}; \
         style-src 'unsafe-inline' {prefix}; \
         img-src {prefix} ride-media: https://ride-media.localhost http://ride-media.localhost data: blob:; \
         font-src {prefix} data:; \
         media-src {prefix} ride-media: https://ride-media.localhost http://ride-media.localhost data: blob:; \
         connect-src 'none'; \
         frame-ancestors 'self' tauri://localhost https://tauri.localhost http://tauri.localhost{dev_ancestors}"
    )
}

fn manifest_ui_assets(dir: &Path) -> Option<(bool, PathBuf)> {
    let manifest_path = dir.join("module.json");
    if !manifest_path.is_file() {
        return None;
    }
    let raw = std::fs::read_to_string(&manifest_path).ok()?;
    let manifest = ModuleManifest::parse(&raw).ok()?;
    let rel_assets = manifest.normalized_assets()?;
    let canon_root = dir.canonicalize().ok()?;
    let canon_assets = dir.join(rel_assets).canonicalize().ok()?;
    if canon_assets.starts_with(&canon_root) && canon_assets.is_dir() {
        return Some((true, canon_assets));
    }
    Some((true, PathBuf::new()))
}

/// Whether a direct `ride-mod://` request for this module package must be refused
/// on the host record alone (`state.json` says disabled or lacks approvals).
fn module_ui_blocked(paths: &RidePaths, storage_key: &str) -> bool {
    let dirs = BundleDirs::from_dir_name(paths, storage_key);
    let Ok(Some(state)) = ride_kernel::bundle::BundleState::load(&dirs.state()) else {
        return false;
    };
    if state.disabled {
        return true;
    }
    let Ok(raw) = std::fs::read_to_string(dirs.code().join("module.json")) else {
        return false;
    };
    let Ok(manifest) = ModuleManifest::parse(&raw) else {
        return false;
    };
    !ride_kernel::bundle::module_effectively_enabled(&manifest, &state)
}

fn resolve_module_ui_root(
    paths: &RidePaths,
    modules: &[SyncedModule],
    storage_key: &str,
) -> Option<PathBuf> {
    if let Some(entry) = modules.iter().find(|m| m.storage_key == storage_key) {
        if let Some(dir) = entry.assets_dir.as_ref()
            && dir.is_dir()
        {
            return Some(dir.clone());
        }
        if let Some(sha) = entry.assets_sha256.as_deref()
            && ride_kernel::bundle::is_valid_sha256_hex(sha)
        {
            let cached = paths.client_ui_cache().join(sha);
            if cached.join(".assets-ready").is_file() {
                return Some(cached);
            }
        }
    }
    if module_ui_blocked(paths, storage_key) {
        return None;
    }
    let code_dir = BundleDirs::from_dir_name(paths, storage_key).code();
    if let Some((_, dir)) = manifest_ui_assets(&code_dir) {
        return dir.is_dir().then_some(dir);
    }
    let installed = code_dir.join("ui");
    installed.is_dir().then_some(installed)
}

#[cfg(test)]
pub fn handle_mod_request(paths: &RidePaths, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    handle_mod_request_with_modules(paths, &[], request)
}

pub fn handle_mod_request_with_modules(
    paths: &RidePaths,
    modules: &[SyncedModule],
    request: &Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let target = match parse_scheme_target(&request.uri().to_string(), "ride-mod") {
        Ok(target) => target,
        Err(status) => return status_response(status, origin),
    };
    let Some(root) = resolve_module_ui_root(paths, modules, &target.scope) else {
        return status_response(StatusCode::NOT_FOUND, origin);
    };
    serve_mod_from_root(&root, &target.rel_path, request, &target.scope)
}

pub fn serve_mod_from_root(
    root: &Path,
    rel_path: &str,
    request: &Request<Vec<u8>>,
    storage_key: &str,
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let rel = if rel_path.is_empty() {
        "index.html"
    } else {
        rel_path
    };
    let csp = build_l2_html_csp(storage_key);
    let html_headers: [(&str, &str); 2] = [
        ("Content-Security-Policy", csp.as_str()),
        ("Cache-Control", "no-store, must-revalidate"),
    ];
    let file_path = match resolve_confined_file(root, rel) {
        Ok(path) => path,
        Err(status) => return status_response(status, origin),
    };
    let is_html = file_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    if is_html {
        serve_file_with_range(request, &file_path, &html_headers)
    } else {
        serve_file_with_range(
            request,
            &file_path,
            &[("Cache-Control", "no-store, must-revalidate")],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::http::StatusCode;

    fn request(
        paths: &RidePaths,
        synced: Option<&[SyncedModule]>,
        uri: &str,
        origin: Option<&str>,
    ) -> Response<Vec<u8>> {
        let mut builder = Request::builder().uri(uri);
        if let Some(origin) = origin {
            builder = builder.header("Origin", origin);
        }
        let req = builder.body(Vec::new()).unwrap();
        match synced {
            Some(synced) => handle_mod_request_with_modules(paths, synced, &req),
            None => handle_mod_request(paths, &req),
        }
    }

    fn get(paths: &RidePaths, uri: &str, origin: Option<&str>) -> Response<Vec<u8>> {
        request(paths, None, uri, origin)
    }

    fn get_synced(
        paths: &RidePaths,
        synced: &[SyncedModule],
        uri: &str,
        origin: Option<&str>,
    ) -> Response<Vec<u8>> {
        request(paths, Some(synced), uri, origin)
    }

    fn header<'a>(res: &'a Response<Vec<u8>>, name: &str) -> &'a str {
        res.headers().get(name).unwrap().to_str().unwrap()
    }

    fn ready_cache(paths: &RidePaths, sha: &str) -> PathBuf {
        let dir = paths.client_ui_cache().join(sha);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".assets-ready"), b"1").unwrap();
        dir
    }

    fn synced_module(id: &str, sha: &str, cache_dir: PathBuf) -> SyncedModule {
        SyncedModule {
            id: id.into(),
            storage_key: ride_kernel::bundle::storage_key(id),
            version: "0.2.0".into(),
            provides: Vec::new(),
            wasm_sha256: "0".repeat(64),
            assets_sha256: Some(sha.to_string()),
            assets_dir: Some(cache_dir),
            capabilities: Vec::new(),
            sandbox_dir: PathBuf::new(),
        }
    }

    fn demo_key() -> String {
        ride_kernel::bundle::storage_key("local/demo")
    }

    fn temp_bundle_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-mod-test-{}", uuid::Uuid::new_v4()));
        let ui_dir = dir.join(format!("modules/{}/code/ui/assets", demo_key()));
        std::fs::create_dir_all(&ui_dir).unwrap();
        std::fs::write(
            dir.join(format!("modules/{}/code/ui/index.html", demo_key())),
            "<!doctype html><html><body>demo</body></html>",
        )
        .unwrap();
        std::fs::write(
            ui_dir.join("entry.js"),
            "export function mount() { return () => {}; }",
        )
        .unwrap();
        std::fs::write(dir.join("secret.txt"), "top-secret").unwrap();
        dir
    }

    struct TestHome(PathBuf);

    impl Drop for TestHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_paths() -> (TestHome, RidePaths) {
        let home = TestHome(temp_bundle_root());
        let paths = RidePaths::new(&home.0);
        (home, paths)
    }

    #[test]
    fn mod_scheme_serves_esm_and_html_csp_and_blocks_traversal() {
        let (_home, paths) = test_paths();
        let dk = demo_key();

        let esm_res = get(
            &paths,
            &format!("ride-mod://{dk}/assets/entry.js"),
            Some("tauri://localhost"),
        );
        assert_eq!(esm_res.status(), StatusCode::OK);
        assert_eq!(
            header(&esm_res, "content-type"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            header(&esm_res, "access-control-allow-origin"),
            "tauri://localhost"
        );

        let html_res = get(
            &paths,
            &format!("https://ride-mod.localhost/{dk}/index.html"),
            Some("https://tauri.localhost"),
        );
        assert_eq!(html_res.status(), StatusCode::OK);
        assert!(html_res.headers().contains_key("content-security-policy"));
        assert_eq!(
            header(&html_res, "access-control-allow-origin"),
            "https://tauri.localhost"
        );

        for evil in [
            format!("ride-mod://{dk}/../../../secret.txt"),
            format!("ride-mod://{dk}/%2e%2e/%2e%2e/%2e%2e/secret.txt"),
            "https://ride-mod.localhost/../secret.txt".to_string(),
        ] {
            assert_eq!(
                get(&paths, &evil, None).status(),
                StatusCode::FORBIDDEN,
                "uri={evil}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn mod_scheme_rejects_symlink_escape() {
        let (home, paths) = test_paths();
        let dk = demo_key();
        let escape_link = home.0.join(format!("modules/{dk}/code/ui/escape.txt"));
        std::os::unix::fs::symlink(home.0.join("secret.txt"), &escape_link).unwrap();

        let res = get(&paths, &format!("ride-mod://{dk}/escape.txt"), None);
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn mod_scheme_resolves_synced_client_cache() {
        let (_home, paths) = test_paths();
        let sha = "a".repeat(64);
        let cache_dir = ready_cache(&paths, &sha);
        std::fs::write(
            cache_dir.join("entry.js"),
            "export function mount() { return 'cached'; }",
        )
        .unwrap();

        let id = "ghcr.io/sheason2019/ride-std-persona";
        let sk = ride_kernel::bundle::storage_key(id);
        let synced = vec![synced_module(id, &sha, cache_dir)];

        let res = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk}/entry.js"),
            Some("tauri://localhost"),
        );
        assert_eq!(res.status(), StatusCode::OK);
        assert!(String::from_utf8_lossy(res.body()).contains("cached"));

        let bad_res = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk}/../../secret.txt"),
            None,
        );
        assert_eq!(bad_res.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn mod_scheme_refuses_a_disabled_module_even_when_its_files_are_on_disk() {
        let (_home, paths) = test_paths();
        let persona_dirs = BundleDirs::new(&paths, "local/persona");
        let other_dirs = BundleDirs::new(&paths, "local/other");
        let persona_sk = ride_kernel::bundle::storage_key("local/persona");
        let other_sk = ride_kernel::bundle::storage_key("local/other");
        for (dirs, part) in [(&persona_dirs, "persona"), (&other_dirs, "other")] {
            std::fs::create_dir_all(dirs.code().join("ui")).unwrap();
            std::fs::write(
                dirs.code().join("ui/entry.js"),
                format!("export const part = '{part}';"),
            )
            .unwrap();
            let manifest = serde_json::json!({
                "id": format!("local/{part}"),
                "version": "0.2.0",
                "protocol": ride_kernel::wasm::PROTOCOL_VERSION,
                "wasm": "mod.wasm",
                "assets": "ui",
            });
            std::fs::write(dirs.code().join("module.json"), manifest.to_string()).unwrap();
        }
        let mut state = ride_kernel::bundle::BundleState::new("local/persona", "0.2.0");
        state.disabled = true;
        state.save(&persona_dirs.state()).unwrap();
        ride_kernel::bundle::BundleState::new("local/other", "0.2.0")
            .save(&other_dirs.state())
            .unwrap();

        // No synced entry: only the disk fallback could serve this, and the
        // host record says the module is off.
        let blocked = get(&paths, &format!("ride-mod://{persona_sk}/entry.js"), None);
        assert_eq!(blocked.status(), StatusCode::NOT_FOUND);
        assert!(!String::from_utf8_lossy(blocked.body()).contains("persona"));

        // Its sibling module package is untouched by the switch.
        let allowed = get(&paths, &format!("ride-mod://{other_sk}/entry.js"), None);
        assert_eq!(allowed.status(), StatusCode::OK);
        assert!(String::from_utf8_lossy(allowed.body()).contains("other"));

        // Disabling the sibling package blocks it the same way.
        let mut state = ride_kernel::bundle::BundleState::load(&other_dirs.state())
            .unwrap()
            .expect("state exists");
        state.disabled = true;
        state.save(&other_dirs.state()).unwrap();
        let blocked = get(&paths, &format!("ride-mod://{other_sk}/entry.js"), None);
        assert_eq!(blocked.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn mod_scheme_scopes_l2_html_csp_per_module_storage_key() {
        let (_home, paths) = test_paths();
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        let dir_a = ready_cache(&paths, &sha_a);
        let dir_b = ready_cache(&paths, &sha_b);
        std::fs::write(dir_a.join("index.html"), "<html>a</html>").unwrap();
        std::fs::write(dir_b.join("index.html"), "<html>b</html>").unwrap();

        let sk_a = ride_kernel::bundle::storage_key("local/mod-a");
        let sk_b = ride_kernel::bundle::storage_key("local/mod-b");
        let synced = vec![
            synced_module("local/mod-a", &sha_a, dir_a),
            synced_module("local/mod-b", &sha_b, dir_b),
        ];

        let res_a = get_synced(
            &paths,
            &synced,
            &format!("ride-mod://{sk_a}/index.html"),
            None,
        );
        assert_eq!(res_a.status(), StatusCode::OK);
        let csp_a = header(&res_a, "content-security-policy");
        assert!(csp_a.contains("default-src 'none'"), "csp={csp_a}");
        assert!(csp_a.contains("connect-src 'none'"), "csp={csp_a}");
        assert!(
            csp_a.contains(&format!(
                "script-src ride-mod://{sk_a}/ https://ride-mod.localhost/{sk_a}/ http://ride-mod.localhost/{sk_a}/;"
            )),
            "csp={csp_a}"
        );
        assert!(!csp_a.contains(&sk_b), "csp={csp_a}");
        assert!(!csp_a.contains("script-src 'self'"), "csp={csp_a}");

        let res_b = get_synced(
            &paths,
            &synced,
            &format!("https://ride-mod.localhost/{sk_b}/index.html"),
            None,
        );
        assert_eq!(res_b.status(), StatusCode::OK);
        let csp_b = header(&res_b, "content-security-policy");
        assert!(
            csp_b.contains(&format!(
                "script-src ride-mod://{sk_b}/ https://ride-mod.localhost/{sk_b}/ http://ride-mod.localhost/{sk_b}/;"
            )),
            "csp={csp_b}"
        );
        assert!(!csp_b.contains(&sk_a), "csp={csp_b}");
    }

    #[test]
    fn mod_scheme_serves_wry_reverted_localhost_form() {
        // Wry on Android/Windows reverts http(s)://ride-mod.localhost/<storage_key>/...
        // to ride-mod://localhost/<storage_key>/... before invoking the handler.
        let (_home, paths) = test_paths();
        let dk = demo_key();

        for uri in [
            format!("ride-mod://localhost/{dk}/index.html"),
            format!("ride-mod://localhost/{dk}/assets/entry.js"),
            format!("http://ride-mod.localhost/{dk}/index.html"),
        ] {
            let res = get(&paths, &uri, Some("http://tauri.localhost"));
            assert_eq!(res.status(), StatusCode::OK, "uri={uri}");
            assert_eq!(
                header(&res, "access-control-allow-origin"),
                "http://tauri.localhost",
                "uri={uri}"
            );
        }

        let opaque_res = get(
            &paths,
            &format!("ride-mod://localhost/{dk}/assets/entry.js"),
            Some("null"),
        );
        assert_eq!(opaque_res.status(), StatusCode::OK);
        assert_eq!(header(&opaque_res, "access-control-allow-origin"), "*");

        for uri in [
            "ride-mod://localhost/".to_string(),
            "ride-mod://localhost/../secret.txt".to_string(),
            format!("ride-mod://localhost/{dk}/../../secret.txt"),
        ] {
            assert_eq!(
                get(&paths, &uri, None).status(),
                StatusCode::FORBIDDEN,
                "uri={uri}"
            );
        }
    }

    #[test]
    fn mod_scheme_allows_dev_server_frame_ancestors_in_debug_builds() {
        let csp = build_l2_html_csp("ghcr.io_sheason2019_ride-std-chat");
        let ancestors = csp
            .split("frame-ancestors ")
            .nth(1)
            .expect("frame-ancestors present");
        if cfg!(debug_assertions) {
            assert!(ancestors.contains("http://localhost:1420"), "csp={csp}");
            assert!(ancestors.contains("http://127.0.0.1:1420"), "csp={csp}");
        } else {
            assert!(!ancestors.contains("http://localhost:1420"), "csp={csp}");
            assert!(!ancestors.contains("http://127.0.0.1:1420"), "csp={csp}");
        }
    }
}
