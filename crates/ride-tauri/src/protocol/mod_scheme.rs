use std::path::{Path, PathBuf};

use ride_kernel::RidePaths;
use ride_kernel::bundle::BundleDirs;
use tauri::http::{Request, Response};

use super::{
    allowed_origin, parse_scheme_target, resolve_confined_file, serve_file_with_range,
    status_response,
};

const L2_HTML_CSP: &str = "default-src 'self' ride-mod: https://ride-mod.localhost; \
    script-src 'self' ride-mod: https://ride-mod.localhost; \
    style-src 'self' 'unsafe-inline' ride-mod: https://ride-mod.localhost; \
    img-src 'self' ride-mod: https://ride-mod.localhost ride-media: https://ride-media.localhost data: blob:; \
    connect-src 'none'; frame-ancestors 'self' tauri://localhost https://tauri.localhost";

pub fn resolve_bundle_ui_root(paths: &RidePaths, bundle_name: &str) -> PathBuf {
    let installed = BundleDirs::new(paths, bundle_name).code().join("ui");
    if installed.is_dir() {
        return installed;
    }
    if let Some(override_dir) = std::env::var_os("RIDE_BUNDLE_DIR") {
        let candidate = PathBuf::from(override_dir).join("ui").join(bundle_name);
        if candidate.is_dir() {
            return candidate;
        }
    }
    installed
}

pub fn handle_mod_request(paths: &RidePaths, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let target = match parse_scheme_target(&request.uri().to_string(), "ride-mod") {
        Ok(target) => target,
        Err(status) => return status_response(status, origin),
    };
    let root = resolve_bundle_ui_root(paths, &target.scope);
    serve_mod_from_root(&root, &target.rel_path, request)
}

pub fn serve_mod_from_root(
    root: &Path,
    rel_path: &str,
    request: &Request<Vec<u8>>,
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
        serve_file_with_range(
            request,
            &file_path,
            &[("Content-Security-Policy", L2_HTML_CSP)],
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
}
