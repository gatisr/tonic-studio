//! Embedded static web UI (rust-embed of ./static). No X-Frame-Options: HA iframe panel.
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "static/"]
struct Assets;

/// Serve `path` (without leading `/`; empty = index.html) from the embedded assets, else 404.
/// Every file is `no-cache` + content-hash ETag: browsers revalidate on each load (cheap 304 when
/// unchanged), so a new build never mixes a fresh index.html with stale JS modules.
pub fn asset(path: &str, req_headers: &HeaderMap) -> Response {
    let path = if path.is_empty() { "index.html" } else { path };
    let Some(file) = Assets::get(path) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let hash = file.metadata.sha256_hash();
    let etag = format!(
        "\"{}\"",
        hash[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let cache = [
        (header::ETAG, etag.clone()),
        (header::CACHE_CONTROL, "no-cache".to_string()),
    ];
    let fresh = req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    if fresh {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    (
        cache,
        [(header::CONTENT_TYPE, mime.as_ref().to_string())],
        file.data,
    )
        .into_response()
}
