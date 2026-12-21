use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rust_embed::Embed;
use serde_json::json;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
                    img-src 'self' data:; font-src 'self'; connect-src 'self'; \
                    frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

#[derive(Embed)]
#[folder = "ui/dist/"]
pub struct StaticAssets;

pub async fn serve_report() -> Response {
    match StaticAssets::get("index.html") {
        Some(content) => {
            let mut resp = (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                content.data.to_vec(),
            )
                .into_response();
            resp.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(CSP),
            );
            resp
        }
        None => (StatusCode::OK, "inspectah refine server running").into_response(),
    }
}

/// The API's path prefix. A request under it that no route matched is an
/// API miss, never a page.
const API_PREFIX: &str = "/api";

/// True for `/api` and `/api/...`, not for a page path such as `/apiary`.
fn is_api_path(path: &str) -> bool {
    path.strip_prefix(API_PREFIX)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Fallback handler: answers an unmatched API path with a JSON 404, serves
/// embedded static files by full path, or falls back to `index.html` for
/// SPA client-side routing.
///
/// Unlike the old `serve_static` route, this receives the full URI path
/// (e.g. `/assets/index-CXipiI4o.js`) and strips only the leading `/` before
/// looking up the file in rust-embed.  This matches the `ui/dist/` directory
/// layout where assets live under `assets/`.
pub async fn serve_fallback(uri: axum::http::Uri) -> Response {
    // Any method: a client that reads only the status must see the miss,
    // not a 200 carrying the app page.
    if is_api_path(uri.path()) {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("no API route for {}", uri.path()) })),
        )
            .into_response();
    }

    let path = uri.path().trim_start_matches('/');

    // Try the exact embedded file first.
    if let Some(content) = StaticAssets::get(path) {
        let mime = mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string();
        let mut resp = (
            StatusCode::OK,
            [(header::CONTENT_TYPE, mime)],
            content.data.to_vec(),
        )
            .into_response();
        resp.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
        return resp;
    }

    // No matching file — serve index.html for SPA client-side routing.
    match StaticAssets::get("index.html") {
        Some(content) => {
            let mut resp = (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                content.data.to_vec(),
            )
                .into_response();
            resp.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(CSP),
            );
            resp
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
