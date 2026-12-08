use std::path::{Path, PathBuf};

use ride_client::SyncedUiModule;
use ride_kernel::RidePaths;
use ride_kernel::bundle::BundleDirs;
use ride_kernel::wasm::BundleManifest;
use tauri::http::{Request, Response};

use super::{
    allowed_origin, is_safe_segment, parse_scheme_target, resolve_confined_file,
    serve_file_with_range, status_response,
};

pub fn build_l2_html_csp(bundle: &str, module: Option<&str>) -> String {
    let prefix = match module {
        Some(module) => {
            format!("ride-mod://{bundle}/{module}/ https://ride-mod.localhost/{bundle}/{module}/")
        }
        None => format!("ride-mod://{bundle}/ https://ride-mod.localhost/{bundle}/"),
    };
    format!(
        "default-src 'none'; \
         script-src {prefix}; \
         style-src 'unsafe-inline' {prefix}; \
         img-src {prefix} ride-media: https://ride-media.localhost data: blob:; \
         font-src {prefix} data:; \
         media-src {prefix} ride-media: https://ride-media.localhost data: blob:; \
         connect-src 'none'; \
         frame-ancestors 'self' tauri://localhost https://tauri.localhost"
    )
}

pub fn resolve_bundle_ui_root(paths: &RidePaths, bundle_name: &str) -> PathBuf {
    let code_dir = BundleDirs::new(paths, bundle_name).code();
    let installed = code_dir.join("ui");
    if installed.is_dir() {
        return installed;
    }
    if let Some(dir) = manifest_ui_root(&code_dir, None) {
        return dir;
    }
    if let Some(override_dir) = std::env::var_os("RIDE_BUNDLE_DIR") {
        let base = PathBuf::from(override_dir);
        let candidate = base.join("ui").join(bundle_name);
        if candidate.is_dir() {
            return candidate;
        }
        if let Some(dir) = manifest_ui_root(&base, Some(bundle_name)) {
            return dir;
        }
    }
    installed
}

fn manifest_ui_root(dir: &Path, expected_bundle: Option<&str>) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(dir.join("bundle.json")).ok()?;
    let manifest = BundleManifest::parse(&raw).ok()?;
    if let Some(name) = expected_bundle
        && manifest.name != name
    {
        return None;
    }
    let canon_root = dir.canonicalize().ok()?;
    for module in manifest.modules {
        let Some(ui) = module.ui else { continue };
        let assets = dir.join(ui.normalized_assets());
        if let Ok(canon_assets) = assets.canonicalize()
            && canon_assets.starts_with(&canon_root)
            && canon_assets.is_dir()
        {
            return Some(canon_assets);
        }
    }
    None
}

fn resolve_module_ui_root(
    paths: &RidePaths,
    ui_modules: &[SyncedUiModule],
    bundle_name: &str,
    module_name: &str,
) -> Option<PathBuf> {
    if let Some(entry) = ui_modules
        .iter()
        .find(|m| m.bundle == bundle_name && m.module == module_name)
    {
        if let Some(dir) = entry.cache_dir.as_ref()
            && dir.is_dir()
        {
            return Some(dir.clone());
        }
        if let Some(sha) = entry.ui_sha256.as_deref()
            && ride_kernel::bundle::is_valid_sha256_hex(sha)
        {
            let cached = paths.client_ui_cache().join(sha);
            if cached.join(".ui-ready").is_file() {
                return Some(cached);
            }
        }
    }
    let code_dir = BundleDirs::new(paths, bundle_name).code();
    if let Some(dir) = module_assets_from_manifest(&code_dir, bundle_name, module_name) {
        return Some(dir);
    }
    if let Some(override_dir) = std::env::var_os("RIDE_BUNDLE_DIR") {
        let base = PathBuf::from(override_dir);
        if let Some(dir) = module_assets_from_manifest(&base, bundle_name, module_name) {
            return Some(dir);
        }
        let nested = base.join("ui").join(bundle_name).join(module_name);
        if nested.is_dir() {
            return Some(nested);
        }
    }
    None
}

fn module_assets_from_manifest(
    dir: &Path,
    bundle_name: &str,
    module_name: &str,
) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(dir.join("bundle.json")).ok()?;
    let manifest = BundleManifest::parse(&raw).ok()?;
    if manifest.name != bundle_name {
        return None;
    }
    let canon_root = dir.canonicalize().ok()?;
    let module = manifest
        .modules
        .into_iter()
        .find(|m| m.name == module_name)?;
    let ui = module.ui?;
    let candidate = dir.join(ui.normalized_assets());
    let canon_assets = candidate.canonicalize().ok()?;
    if canon_assets.starts_with(&canon_root) && canon_assets.is_dir() {
        Some(canon_assets)
    } else {
        None
    }
}

pub fn handle_mod_request(paths: &RidePaths, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    handle_mod_request_with_modules(paths, &[], request)
}

pub fn handle_mod_request_with_modules(
    paths: &RidePaths,
    ui_modules: &[SyncedUiModule],
    request: &Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let target = match parse_scheme_target(&request.uri().to_string(), "ride-mod") {
        Ok(target) => target,
        Err(status) => return status_response(status, origin),
    };
    if let Some((module_seg, rest)) = target.rel_path.split_once('/')
        && is_safe_segment(module_seg)
        && let Some(root) = resolve_module_ui_root(paths, ui_modules, &target.scope, module_seg)
    {
        return serve_mod_from_root(&root, rest, request, &target.scope, Some(module_seg));
    }
    if is_safe_segment(&target.rel_path)
        && let Some(root) =
            resolve_module_ui_root(paths, ui_modules, &target.scope, &target.rel_path)
    {
        return serve_mod_from_root(&root, "", request, &target.scope, Some(&target.rel_path));
    }
    let root = resolve_bundle_ui_root(paths, &target.scope);
    serve_mod_from_root(&root, &target.rel_path, request, &target.scope, None)
}

pub fn serve_mod_from_root(
    root: &Path,
    rel_path: &str,
    request: &Request<Vec<u8>>,
    bundle: &str,
    module: Option<&str>,
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let rel = if rel_path.is_empty() {
        "index.html"
    } else {
        rel_path
    };
    let file_path = match resolve_confined_file(root, rel) {
        Ok(path) => path,
        Err(status) => return status_response(status, origin),
    };
    let is_html = file_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    if is_html {
        let csp = build_l2_html_csp(bundle, module);
        serve_file_with_range(
            request,
            &file_path,
            &[("Content-Security-Policy", csp.as_str())],
        )
    } else {
        serve_file_with_range(request, &file_path, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::http::StatusCode;

    fn temp_bundle_root() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-mod-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("bundles/demo/code/ui/assets")).unwrap();
        std::fs::write(
            dir.join("bundles/demo/code/ui/index.html"),
            "<!doctype html><html><body>demo</body></html>",
        )
        .unwrap();
        std::fs::write(
            dir.join("bundles/demo/code/ui/assets/entry.js"),
            "export function mount() { return () => {}; }",
        )
        .unwrap();
        std::fs::write(dir.join("secret.txt"), "top-secret").unwrap();
        dir
    }

    #[test]
    fn mod_scheme_serves_esm_and_html_csp_and_blocks_traversal() {
        let home = temp_bundle_root();
        let paths = RidePaths::new(&home);

        let esm_req = Request::builder()
            .uri("ride-mod://demo/assets/entry.js")
            .header("Origin", "tauri://localhost")
            .body(Vec::new())
            .unwrap();
        let esm_res = handle_mod_request(&paths, &esm_req);
        assert_eq!(esm_res.status(), StatusCode::OK);
        assert_eq!(
            esm_res.headers().get("content-type").unwrap(),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            esm_res
                .headers()
                .get("access-control-allow-origin")
                .unwrap(),
            "tauri://localhost"
        );

        let html_req = Request::builder()
            .uri("https://ride-mod.localhost/demo/index.html")
            .header("Origin", "https://tauri.localhost")
            .body(Vec::new())
            .unwrap();
        let html_res = handle_mod_request(&paths, &html_req);
        assert_eq!(html_res.status(), StatusCode::OK);
        assert!(html_res.headers().contains_key("content-security-policy"));
        assert_eq!(
            html_res
                .headers()
                .get("access-control-allow-origin")
                .unwrap(),
            "https://tauri.localhost"
        );

        for evil in [
            "ride-mod://demo/../../../secret.txt",
            "ride-mod://demo/%2e%2e/%2e%2e/%2e%2e/secret.txt",
            "https://ride-mod.localhost/../secret.txt",
        ] {
            let bad_req = Request::builder().uri(evil).body(Vec::new()).unwrap();
            let bad_res = handle_mod_request(&paths, &bad_req);
            assert_eq!(bad_res.status(), StatusCode::FORBIDDEN, "uri={evil}");
        }

        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn mod_scheme_rejects_symlink_escape() {
        let home = temp_bundle_root();
        let paths = RidePaths::new(&home);
        let escape_link = home.join("bundles/demo/code/ui/escape.txt");
        std::os::unix::fs::symlink(home.join("secret.txt"), &escape_link).unwrap();

        let req = Request::builder()
            .uri("ride-mod://demo/escape.txt")
            .body(Vec::new())
            .unwrap();
        let res = handle_mod_request(&paths, &req);
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mod_scheme_resolves_synced_client_cache_and_module_subpath() {
        use ride_kernel::wasm::{ModuleUiManifest, ModuleUiMode, ModuleUiTrust};

        let home = temp_bundle_root();
        let paths = RidePaths::new(&home);
        let sha = "a".repeat(64);
        let cache_dir = paths.client_ui_cache().join(&sha);
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join(".ui-ready"), b"1").unwrap();
        std::fs::write(
            cache_dir.join("entry.js"),
            "export function mount() { return 'cached'; }",
        )
        .unwrap();

        let synced = vec![SyncedUiModule {
            bundle: "persona-bundle".into(),
            version: "0.1.0".into(),
            module: "ride-std-persona".into(),
            ui: ModuleUiManifest {
                trust: ModuleUiTrust::Trusted,
                mode: ModuleUiMode::Esm,
                assets: "ui".into(),
                entry: "ui/entry.js".into(),
                routes: Vec::new(),
                slots: Vec::new(),
                shared_context_topics: Vec::new(),
                capabilities: Vec::new(),
                dev_url: None,
            },
            ui_sha256: Some(sha),
            cache_dir: Some(cache_dir),
        }];

        let req = Request::builder()
            .uri("ride-mod://persona-bundle/ride-std-persona/entry.js")
            .header("Origin", "tauri://localhost")
            .body(Vec::new())
            .unwrap();
        let res = handle_mod_request_with_modules(&paths, &synced, &req);
        assert_eq!(res.status(), StatusCode::OK);
        assert!(String::from_utf8_lossy(res.body()).contains("cached"));

        let bad_req = Request::builder()
            .uri("ride-mod://persona-bundle/ride-std-persona/../../secret.txt")
            .body(Vec::new())
            .unwrap();
        let bad_res = handle_mod_request_with_modules(&paths, &synced, &bad_req);
        assert_eq!(bad_res.status(), StatusCode::FORBIDDEN);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mod_scheme_scopes_l2_html_csp_per_bundle_and_module() {
        use ride_kernel::wasm::{ModuleUiManifest, ModuleUiMode, ModuleUiTrust};

        let home = temp_bundle_root();
        let paths = RidePaths::new(&home);
        let dir_a = paths.client_ui_cache().join("a".repeat(64));
        let dir_b = paths.client_ui_cache().join("b".repeat(64));
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join(".ui-ready"), b"1").unwrap();
        std::fs::write(dir_b.join(".ui-ready"), b"1").unwrap();
        std::fs::write(dir_a.join("index.html"), "<html>a</html>").unwrap();
        std::fs::write(dir_b.join("index.html"), "<html>b</html>").unwrap();

        let synced = vec![
            SyncedUiModule {
                bundle: "my-bundle".into(),
                version: "0.1.0".into(),
                module: "mod-a".into(),
                ui: ModuleUiManifest {
                    trust: ModuleUiTrust::Sandboxed,
                    mode: ModuleUiMode::Iframe,
                    assets: "ui".into(),
                    entry: "ui/index.html".into(),
                    routes: Vec::new(),
                    slots: Vec::new(),
                    shared_context_topics: Vec::new(),
                    capabilities: Vec::new(),
                    dev_url: None,
                },
                ui_sha256: Some("a".repeat(64)),
                cache_dir: Some(dir_a),
            },
            SyncedUiModule {
                bundle: "my-bundle".into(),
                version: "0.1.0".into(),
                module: "mod-b".into(),
                ui: ModuleUiManifest {
                    trust: ModuleUiTrust::Sandboxed,
                    mode: ModuleUiMode::Iframe,
                    assets: "ui".into(),
                    entry: "ui/index.html".into(),
                    routes: Vec::new(),
                    slots: Vec::new(),
                    shared_context_topics: Vec::new(),
                    capabilities: Vec::new(),
                    dev_url: None,
                },
                ui_sha256: Some("b".repeat(64)),
                cache_dir: Some(dir_b),
            },
        ];

        let req_a = Request::builder()
            .uri("ride-mod://my-bundle/mod-a/index.html")
            .body(Vec::new())
            .unwrap();
        let res_a = handle_mod_request_with_modules(&paths, &synced, &req_a);
        assert_eq!(res_a.status(), StatusCode::OK);
        let csp_a = res_a
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(csp_a.contains("default-src 'none'"), "csp={csp_a}");
        assert!(csp_a.contains("connect-src 'none'"), "csp={csp_a}");
        assert!(
            csp_a.contains("script-src ride-mod://my-bundle/mod-a/ https://ride-mod.localhost/my-bundle/mod-a/;"),
            "csp={csp_a}"
        );
        assert!(!csp_a.contains("mod-b"), "csp={csp_a}");
        assert!(!csp_a.contains("script-src 'self'"), "csp={csp_a}");

        let req_b = Request::builder()
            .uri("https://ride-mod.localhost/my-bundle/mod-b/index.html")
            .body(Vec::new())
            .unwrap();
        let res_b = handle_mod_request_with_modules(&paths, &synced, &req_b);
        assert_eq!(res_b.status(), StatusCode::OK);
        let csp_b = res_b
            .headers()
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            csp_b.contains("script-src ride-mod://my-bundle/mod-b/ https://ride-mod.localhost/my-bundle/mod-b/;"),
            "csp={csp_b}"
        );
        assert!(!csp_b.contains("mod-a"), "csp={csp_b}");

        let _ = std::fs::remove_dir_all(&home);
    }
}
