use std::path::Path;

use ride_kernel::KernelRuntime;
use tauri::http::{Request, Response, StatusCode};

use crate::commands::media::resolve_media_file;

use super::{
    allowed_origin, parse_scheme_target, resolve_confined_file, serve_file_with_range,
    status_response,
};

pub async fn handle_media_request(
    client: Option<KernelRuntime>,
    request: Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let Some(client) = client else {
        return status_response(StatusCode::SERVICE_UNAVAILABLE, origin);
    };
    let target = match parse_scheme_target(&request.uri().to_string(), "ride-media") {
        Ok(target) => target,
        Err(status) => return status_response(status, origin),
    };
    if target.rel_path.is_empty()
        || target.rel_path.contains("..")
        || target.rel_path.contains('\\')
        || target.rel_path.contains('\0')
    {
        return status_response(StatusCode::FORBIDDEN, origin);
    }

    let resolved = match resolve_media_file(&client, &target.scope, &target.rel_path).await {
        Ok(path) => path,
        Err(err) if err.status == Some(403) => {
            return status_response(StatusCode::FORBIDDEN, origin);
        }
        Err(_) => return status_response(StatusCode::NOT_FOUND, origin),
    };
    if !resolved.is_file() {
        return status_response(StatusCode::NOT_FOUND, origin);
    }
    serve_file_with_range(
        &request,
        &resolved,
        &[("Cache-Control", "private, max-age=3600")],
    )
}

pub fn serve_media_from_root(root: &Path, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let origin = allowed_origin(request.headers());
    let target = match parse_scheme_target(&request.uri().to_string(), "ride-media") {
        Ok(target) => target,
        Err(status) => return status_response(status, origin),
    };
    let scope_root = root.join(&target.scope);
    let file_path = match resolve_confined_file(&scope_root, &target.rel_path) {
        Ok(path) => path,
        Err(status) => return status_response(status, origin),
    };
    serve_file_with_range(
        request,
        &file_path,
        &[("Cache-Control", "private, max-age=3600")],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_media_root() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ride-media-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("agent-1/uploads")).unwrap();
        std::fs::write(dir.join("agent-1/uploads/clip.mp4"), b"0123456789abcdef").unwrap();
        std::fs::write(dir.join("outside.txt"), b"secret").unwrap();
        dir
    }

    #[test]
    fn media_scheme_supports_206_range_open_suffix_and_416() {
        let root = temp_media_root();

        let partial = Request::builder()
            .uri("ride-media://agent-1/uploads/clip.mp4")
            .header("Range", "bytes=4-9")
            .body(Vec::new())
            .unwrap();
        let res = serve_media_from_root(&root, &partial);
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.headers().get("content-range").unwrap(), "bytes 4-9/16");
        assert_eq!(res.headers().get("accept-ranges").unwrap(), "bytes");
        assert_eq!(res.body(), b"456789");

        let open_end = Request::builder()
            .uri("https://ride-media.localhost/agent-1/uploads/clip.mp4")
            .header("Range", "bytes=12-")
            .body(Vec::new())
            .unwrap();
        let res = serve_media_from_root(&root, &open_end);
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            res.headers().get("content-range").unwrap(),
            "bytes 12-15/16"
        );
        assert_eq!(res.body(), b"cdef");

        let suffix = Request::builder()
            .uri("ride-media://agent-1/uploads/clip.mp4")
            .header("Range", "bytes=-3")
            .body(Vec::new())
            .unwrap();
        let res = serve_media_from_root(&root, &suffix);
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            res.headers().get("content-range").unwrap(),
            "bytes 13-15/16"
        );
        assert_eq!(res.body(), b"def");

        let oob = Request::builder()
            .uri("ride-media://agent-1/uploads/clip.mp4")
            .header("Range", "bytes=99-120")
            .body(Vec::new())
            .unwrap();
        let res = serve_media_from_root(&root, &oob);
        assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(res.headers().get("content-range").unwrap(), "bytes */16");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn media_scheme_serves_wry_reverted_localhost_form() {
        let root = temp_media_root();

        for uri in [
            "ride-media://localhost/agent-1/uploads/clip.mp4",
            "http://ride-media.localhost/agent-1/uploads/clip.mp4",
        ] {
            let req = Request::builder().uri(uri).body(Vec::new()).unwrap();
            let res = serve_media_from_root(&root, &req);
            assert_eq!(res.status(), StatusCode::OK, "uri={uri}");
            assert_eq!(res.body(), b"0123456789abcdef", "uri={uri}");
        }

        let empty = Request::builder()
            .uri("ride-media://localhost/")
            .body(Vec::new())
            .unwrap();
        assert_eq!(
            serve_media_from_root(&root, &empty).status(),
            StatusCode::FORBIDDEN
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn media_scheme_rejects_traversal_outside_scope() {
        let root = temp_media_root();
        let bad = Request::builder()
            .uri("ride-media://agent-1/../../outside.txt")
            .body(Vec::new())
            .unwrap();
        let res = serve_media_from_root(&root, &bad);
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&root);
    }
}
