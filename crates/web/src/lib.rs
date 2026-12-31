pub mod adapter;
pub mod aggregate_handlers;
pub mod assets;
pub mod error;
pub mod handlers;
mod package_rpm;
pub mod sysctl_view;
pub mod upload;
pub mod web_types;

use axum::Router;
use axum::http::{HeaderValue, Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use handlers::AppState;
use std::sync::Arc;
use tower_http::cors::{AllowOrigin, CorsLayer};

/// Largest RPM `/api/upload-rpm` accepts, 256 MiB: the archive member
/// limit, so an RPM refine stages always fits a member of its export and
/// the export loads back. `upload::stage` counts it on the RPM field
/// itself and answers 413 at the first byte past it.
pub const UPLOAD_RPM_LIMIT_BYTES: u64 =
    inspectah_pipeline::archive::ArchiveLimits::SCAN.member_bytes;
/// Room for the multipart framing around the one field the route takes:
/// its boundary lines and part headers.
pub const UPLOAD_FRAMING_ALLOWANCE_BYTES: usize = 64 * 1024;
/// Largest `/api/upload-rpm` request body accepted: the RPM limit plus
/// [`UPLOAD_FRAMING_ALLOWANCE_BYTES`]. An overrun arrives at the handler
/// as a `MultipartError` whose `status()` is 413.
pub const UPLOAD_REQUEST_LIMIT_BYTES: usize =
    UPLOAD_RPM_LIMIT_BYTES as usize + UPLOAD_FRAMING_ALLOWANCE_BYTES;
/// Largest body accepted on every other route.
const DEFAULT_LIMIT_BYTES: usize = 1024 * 1024;

/// Middleware that rejects POST requests with a mismatched Origin header.
///
/// Defense-in-depth beyond CORS preflight: even if a browser somehow
/// skips preflight, mutating requests from foreign origins are blocked.
/// Requests with no Origin header (non-browser clients like curl) are allowed.
/// Normalize 127.0.0.1 ↔ localhost so both resolve to the same origin.
fn normalize_loopback(origin: &str) -> String {
    origin.replace("://localhost", "://127.0.0.1")
}

async fn origin_guard(
    served_origin: String,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    if req.method() == Method::POST || req.method() == Method::DELETE {
        match req.headers().get("origin") {
            Some(origin)
                if normalize_loopback(origin.to_str().unwrap_or(""))
                    == normalize_loopback(&served_origin) =>
            {
                // Origin matches — allow
            }
            None => {
                // No Origin header — allow (non-browser clients)
            }
            Some(origin) => {
                eprintln!(
                    "{}",
                    origin_refusal_line(req.method(), req.uri().path(), origin, &served_origin)
                );
                return (
                    StatusCode::FORBIDDEN,
                    axum::response::Json(serde_json::json!({"error": "origin not allowed"})),
                )
                    .into_response();
            }
        }
    }
    next.run(req).await
}

/// Most bytes of the refused Origin, and of the request path, that the
/// refusal log line writes. A real origin is a scheme, a host and a port,
/// far shorter; the cap keeps a client that sends one as long as the
/// request head allows from writing that much to stderr per request.
const REFUSAL_LOG_FIELD_BYTES: usize = 256;

/// The server's log line for a write `origin_guard` refused. An operator
/// who forwarded refine to another local port sees every change refused,
/// so the line names the origin the browser sent and the one to open.
/// The origin and the path are each cut at [`REFUSAL_LOG_FIELD_BYTES`]
/// and escaped with `escape_ascii`, which escapes every byte that is not
/// printable ASCII (a tab and a quote included), so a hostile header
/// cannot write terminal controls or end its own quotes.
fn origin_refusal_line(
    method: &Method,
    path: &str,
    origin: &HeaderValue,
    served_origin: &str,
) -> String {
    let (path, path_cut) = log_field(path.as_bytes());
    let (origin, origin_cut) = log_field(origin.as_bytes());
    format!(
        "refused {method} {path}{path_cut}: Origin \"{origin}\"{origin_cut} is not this \
         server's origin; open the page at {served_origin}"
    )
}

/// `bytes` cut at [`REFUSAL_LOG_FIELD_BYTES`] and escaped, and the mark
/// that follows it: empty, or what was cut, outside any quotes.
fn log_field(bytes: &[u8]) -> (String, String) {
    let shown = &bytes[..bytes.len().min(REFUSAL_LOG_FIELD_BYTES)];
    let cut = if shown.len() < bytes.len() {
        format!(" [cut at {} of {} bytes]", shown.len(), bytes.len())
    } else {
        String::new()
    };
    (shown.escape_ascii().to_string(), cut)
}

/// Hostnames a request may name. The server binds 127.0.0.1 only, so a
/// legitimate request names the loopback by literal or by `localhost`. A
/// DNS-rebinding page names its own domain, which it cannot make one of
/// these.
const ALLOWED_HOSTNAMES: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];

/// Whether an authority (`host[:port]`) names the loopback. Any port is
/// accepted so an SSH forward to a different local port can still load
/// the UI; writes stay pinned to the served port by `origin_guard`.
fn is_loopback_authority(authority: &str) -> bool {
    // `port` keeps its leading ':' so "host:" (empty port) is refused.
    let (host, port) = if authority.starts_with('[') {
        match authority.find(']') {
            Some(end) => authority.split_at(end + 1),
            None => return false,
        }
    } else {
        match authority.find(':') {
            Some(colon) => authority.split_at(colon),
            None => (authority, ""),
        }
    };
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    port_ok
        && ALLOWED_HOSTNAMES
            .iter()
            .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

/// Middleware that refuses any request not addressed to a loopback name.
///
/// Closes DNS rebinding: once an attacker's name resolves to 127.0.0.1,
/// its page is same-origin with this server and the browser lets it read
/// every GET. The `Host` header still carries the attacker's name.
///
/// More than one `Host` field is refused. HTTP/1.x must carry exactly one
/// (RFC 9112 §3.2), absolute-form target or not. HTTP/2 and later may
/// carry the authority in `:authority` alone, which hyper maps into the
/// request URI (RFC 9113 §8.3.1). Every authority named, `Host` and the
/// URI's alike, must be a loopback one, and a request naming none is
/// refused.
async fn host_guard(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let host_fields: Vec<&str> = req
        .headers()
        .get_all(axum::http::header::HOST)
        .iter()
        .map(|h| h.to_str().unwrap_or(""))
        .collect();
    let host_count_ok = if req.version() >= axum::http::Version::HTTP_2 {
        host_fields.len() <= 1
    } else {
        host_fields.len() == 1
    };
    let uri_authority = req.uri().authority().map(|a| a.as_str());
    let named: Vec<&str> = host_fields.into_iter().chain(uri_authority).collect();
    if !host_count_ok || named.is_empty() || !named.iter().all(|a| is_loopback_authority(a)) {
        return (
            StatusCode::FORBIDDEN,
            axum::response::Json(serde_json::json!({"error": "host not allowed"})),
        )
            .into_response();
    }
    next.run(req).await
}

pub fn router(state: Arc<AppState>, served_origin: &str) -> Router {
    let localhost_origin = served_origin.replace("://127.0.0.1", "://localhost");
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list([
            HeaderValue::from_str(served_origin).unwrap(),
            HeaderValue::from_str(&localhost_origin).unwrap(),
        ]))
        .allow_methods([Method::GET, Method::POST, Method::DELETE])
        .allow_headers([
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderName::from_static(handlers::ACK_SENSITIVE_HEADER),
            axum::http::HeaderName::from_static("x-acknowledge-sensitive"), // legacy
        ])
        // A response header a browser cannot read is a warning nobody
        // sees; the export's demotion warnings travel in one.
        .expose_headers([axum::http::HeaderName::from_static(
            handlers::EXPORT_WARNINGS_HEADER,
        )]);

    let served = served_origin.to_string();

    Router::new()
        .route("/", get(assets::serve_report))
        .route("/api/health", get(handlers::health))
        .route("/api/view", get(handlers::get_view))
        .route("/api/op", post(handlers::apply_op))
        .route("/api/undo", post(handlers::undo))
        .route("/api/redo", post(handlers::redo))
        .route("/api/reset", post(handlers::reset))
        .route("/api/ops", get(handlers::get_ops))
        .route("/api/changes", get(handlers::get_changes))
        .route("/api/tarball", post(handlers::export_tarball))
        .route(
            "/api/local-user-delivery",
            post(handlers::set_local_user_delivery),
        )
        .route("/api/user-password", post(handlers::user_password))
        .route("/api/user-preview", get(handlers::user_preview))
        .route("/api/set-package-pin", post(handlers::set_package_pin))
        .route(
            "/api/set-bulk-package-pin",
            post(handlers::set_bulk_package_pin),
        )
        .route(
            "/api/aggregate/view",
            get(aggregate_handlers::aggregate_view),
        )
        .route(
            "/api/aggregate/diff",
            post(aggregate_handlers::aggregate_diff),
        )
        .route(
            "/api/batch-toggle/{group_slug}",
            post(handlers::batch_toggle_group),
        )
        .route("/api/groups", get(handlers::get_groups))
        .route("/api/snapshot/sections", get(handlers::get_sections))
        .route(
            "/api/viewed",
            get(handlers::get_viewed).post(handlers::mark_viewed),
        )
        .route(
            "/api/upload-rpm",
            post(upload::upload_rpm).layer(axum::extract::DefaultBodyLimit::max(
                UPLOAD_REQUEST_LIMIT_BYTES,
            )),
        )
        .route(
            "/api/upload-rpm/{name}/{arch}",
            delete(upload::delete_uploaded_rpm),
        )
        .layer(cors)
        .layer(axum::middleware::from_fn(move |req, next| {
            origin_guard(served.clone(), req, next)
        }))
        .layer(axum::extract::DefaultBodyLimit::max(DEFAULT_LIMIT_BYTES))
        .with_state(state)
        .fallback(assets::serve_fallback)
        // Outermost, and after `.fallback()` on purpose: in axum 0.8 a
        // fallback set after `.layer()` is not wrapped by that layer, so
        // the layers above do not reach the static-asset fallback. This
        // one must, or a rebinding page could still load through it.
        .layer(axum::middleware::from_fn(host_guard))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line names the refused origin and the one to open, and escapes
    /// a byte the header carried that is not visible ASCII.
    #[test]
    fn origin_refusal_line_names_both_origins_and_escapes_controls() {
        let line = origin_refusal_line(
            &Method::POST,
            "/api/op",
            &HeaderValue::from_static("http://localhost:9000"),
            "http://127.0.0.1:8642",
        );
        assert_eq!(
            line,
            "refused POST /api/op: Origin \"http://localhost:9000\" is not this \
             server's origin; open the page at http://127.0.0.1:8642"
        );

        // A header value cannot hold an ASCII control byte, but it can hold
        // 0x9b, which some terminals read as the C1 control sequence
        // introducer.
        let hostile = HeaderValue::from_bytes(b"http://x\x9b2J").unwrap();
        let line = origin_refusal_line(&Method::POST, "/api/op", &hostile, "http://127.0.0.1:8642");
        assert!(line.is_ascii(), "{line:?}");
        assert!(line.contains("\\x9b"), "{line:?}");

        // A header value can hold a horizontal tab, which is escaped too,
        // as is a quote, so the value cannot end its own quotes early.
        let tabbed = HeaderValue::from_bytes(b"http://x\t\"y").unwrap();
        let line = origin_refusal_line(&Method::POST, "/api/op", &tabbed, "http://127.0.0.1:8642");
        assert!(line.contains("Origin \"http://x\\t\\\"y\" is"), "{line:?}");
    }

    /// A client on the loopback can send an Origin and a path as long as
    /// the request head allows. The line keeps the first
    /// [`REFUSAL_LOG_FIELD_BYTES`] of each and says how long each was.
    #[test]
    fn origin_refusal_line_cuts_a_long_origin_and_path() {
        let long_origin = format!("http://{}", "a".repeat(10_000));
        let long_path = format!("/api/{}", "p".repeat(10_000));
        let line = origin_refusal_line(
            &Method::DELETE,
            &long_path,
            &HeaderValue::from_str(&long_origin).unwrap(),
            "http://127.0.0.1:8642",
        );
        let origin_shown = &long_origin[..REFUSAL_LOG_FIELD_BYTES];
        let path_shown = &long_path[..REFUSAL_LOG_FIELD_BYTES];
        assert_eq!(
            line,
            format!(
                "refused DELETE {path_shown} [cut at {REFUSAL_LOG_FIELD_BYTES} of 10005 bytes]: \
                 Origin \"{origin_shown}\" [cut at {REFUSAL_LOG_FIELD_BYTES} of 10007 bytes] \
                 is not this server's origin; open the page at http://127.0.0.1:8642"
            )
        );

        // The cap counts the bytes the header holds, so escaping cannot
        // stretch the line past four times it.
        let wide = HeaderValue::from_bytes(&[0x9b; 10_000]).unwrap();
        let line = origin_refusal_line(&Method::POST, "/api/op", &wide, "http://127.0.0.1:8642");
        assert!(
            line.len() < 4 * REFUSAL_LOG_FIELD_BYTES + 200,
            "{}",
            line.len()
        );
        assert!(line.contains(&format!(
            "[cut at {REFUSAL_LOG_FIELD_BYTES} of 10000 bytes]"
        )));
    }
}
