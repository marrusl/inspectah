use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::completeness::Completeness;
use inspectah_core::types::repo::RepoId;
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_pipeline::export_warning::{ExportWarning, ExportWarningKind};
use inspectah_refine::repo_index::{DISTRO_REPOS, RepoIndex};
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{
    RefinementOp, RepoControl, RepoProvenance, TimelineEntry, UserPasswordOp,
};
use serde::Deserialize;
use serde_json::json;

/// Primary header name for acknowledging sensitive data exports.
/// Both this and the legacy header are accepted for backward compatibility.
pub const ACK_SENSITIVE_HEADER: &str = "x-ack-sensitive";
/// Where `POST /api/tarball` reports what it demoted.
///
/// **This is a UI affordance, not the record.** Every demotion is already
/// in the artifact, as a per-package `# FIXME` line in the exported
/// Containerfile, which every consumer of the tarball gets whatever route
/// produced it. That is why the CLI export not surfacing this
/// header costs it nothing, and why truncating the list below loses a
/// convenience rather than a fact.
///
/// The value is a JSON array of `{"kind": ..., "text": ...}` objects, the
/// serialized [`ExportWarning`], with `kind` either `"failure"` or
/// `"notice"`, so a client never infers severity from the text.
///
/// The body of this route is the tarball itself, so the list travels as a
/// JSON array in a header, and two layers make that safe for a string a
/// scanned snapshot named. `serde_json::to_string` escapes the C0 range,
/// so header injection is closed before `sanitize_package_id` is
/// consulted. It does *not* escape DEL or anything non-ASCII, both of
/// which `HeaderValue` rejects -- an unsanitized one would turn this
/// export into a 500 -- so the sanitizer is load-bearing for those
/// rather than a second opinion. `warnings_header_value_escapes_c0_and_\
/// leaves_the_rest_to_the_sanitizer` pins which layer owns what.
pub const EXPORT_WARNINGS_HEADER: &str = "x-export-warnings";

/// How many warnings the header carries before it summarizes the rest.
///
/// One warning per unprovable uploaded package, and a snapshot chooses
/// how many of those there are, so the array is attacker-sized. Browsers
/// and proxies drop headers at 8-16 KB, which would make the export
/// undownloadable or strip the warnings silently; twenty of these is
/// about a kilobyte.
const MAX_HEADER_WARNINGS: usize = 20;

/// Most bytes the header value holds, the tail included: under the
/// 8 KB at which browsers and proxies may drop a header, with room for
/// the response's other headers. The count cap alone does not bound
/// this, since an entry can be long (a fleet's account line states its
/// consequence in full).
const MAX_HEADER_BYTES: usize = 7 * 1024;

/// Room [`warnings_header_value`] keeps for its tail entry: the comma,
/// the longest kind, the text with a count of any width, and the braces.
const HEADER_TAIL_BYTES: usize = 64;

/// Render the export warnings as a JSON array small enough for a header.
///
/// It carries the leading run of whole entries that stays within
/// [`MAX_HEADER_WARNINGS`] entries and [`MAX_HEADER_BYTES`] bytes, and the
/// rest collapse into one `"...and N more"` entry. Its kind is the most
/// serious kind it stands for: a failure when any dropped entry is one,
/// else a notice, so a consumer that styles by kind never under-states
/// what it cannot show. The list itself stays complete: this is the only
/// place it is bounded.
fn warnings_header_value(warnings: &[ExportWarning]) -> String {
    // `[` and `]`, then each entry and its comma.
    let mut bytes: usize = 2;
    let mut fit = 0;
    for (i, warning) in warnings.iter().take(MAX_HEADER_WARNINGS).enumerate() {
        let entry = serde_json::to_string(warning).map_or(usize::MAX, |e| e.len() + 1);
        let tail = if i + 1 < warnings.len() {
            HEADER_TAIL_BYTES
        } else {
            0
        };
        if bytes.saturating_add(entry).saturating_add(tail) > MAX_HEADER_BYTES {
            break;
        }
        bytes += entry;
        fit += 1;
    }
    let (shown, dropped) = warnings.split_at(fit);
    let mut values: Vec<ExportWarning> = shown.to_vec();
    if !dropped.is_empty() {
        let text = format!("...and {} more", dropped.len());
        values.push(
            if dropped
                .iter()
                .any(|w| w.kind() == ExportWarningKind::Failure)
            {
                ExportWarning::failure(text)
            } else {
                ExportWarning::notice(text)
            },
        );
    }
    serde_json::to_string(&values).unwrap_or_else(|_| "[]".into())
}
const LEGACY_ACK_SENSITIVE_HEADER: &str = "x-acknowledge-sensitive";

/// Produce a display version that avoids duplicating what's already in pretty_name.
///
/// Cases:
/// - "CentOS Stream 9" + "9"       → "" (exact match, pretty_name is sufficient)
/// - "Fedora Linux 41 (Server)" + "41" → "" (version appears inside pretty_name)
/// - "RHEL 9.4 (Plow)" + "9.4"    → "" (exact match inside pretty_name)
/// - "RHEL 10" + "10.2"           → "(10.2)" (major in name, minor is new info)
/// - "RHEL" + "10.2"              → "10.2" (no version in name at all)
fn deduplicate_version(pretty_name: &str, version_id: &str) -> String {
    if version_id.is_empty() {
        return String::new();
    }
    // Exact version already appears as a word boundary in pretty_name
    for (i, _) in pretty_name.match_indices(version_id) {
        let before_ok = i == 0 || !pretty_name.as_bytes()[i - 1].is_ascii_alphanumeric();
        let after = i + version_id.len();
        let after_ok =
            after >= pretty_name.len() || !pretty_name.as_bytes()[after].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return String::new();
        }
    }
    // Major part appears but version_id has a minor (e.g., name has "10", version is "10.2")
    if let Some(major) = version_id.split('.').next()
        && major != version_id
    {
        for (i, _) in pretty_name.match_indices(major) {
            let before_ok = i == 0 || !pretty_name.as_bytes()[i - 1].is_ascii_alphanumeric();
            let after = i + major.len();
            let after_ok = after >= pretty_name.len()
                || !pretty_name.as_bytes()[after].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return format!("({version_id})");
            }
        }
    }

    // No overlap at all
    version_id.to_string()
}
use std::sync::{Arc, Mutex};

use crate::error::AppError;

/// Shared application state. The session mutex is the whole of it:
/// every surface projects from the session on each request, so there is
/// no server-lifetime copy of its state to go stale (§ 3.9).
pub struct AppState {
    pub session: Arc<Mutex<RefineSession>>,
}

pub use crate::web_types::*;

// -- Viewed tracking request body -----------------------------------------

#[derive(Deserialize)]
pub struct ViewedRequest {
    pub id: String,
}

// -- Tarball export request body ------------------------------------------

#[derive(Deserialize)]
pub struct TarballRequest {
    pub generation: u64,
}

// -- User endpoint request bodies -----------------------------------------

/// `{"delivery": "provisioning" | "image"}`: the users section's switch.
#[derive(Deserialize)]
pub struct LocalUserDeliveryRequest {
    pub delivery: LocalUserDelivery,
}

#[derive(Deserialize)]
pub struct UserPasswordRequest {
    pub username: String,
    pub choice: String,
    pub hash: Option<String>,
}

// -- Language package pin endpoint request bodies -------------------------

#[derive(Deserialize)]
pub struct SetPackagePinRequest {
    pub ecosystem: String,
    pub env_path: String,
    pub package: String,
    pub version: String,
    pub pinned: bool,
}

#[derive(Deserialize)]
pub struct SetBulkPackagePinRequest {
    pub ecosystem: String,
    pub env_path: String,
    pub pinned: bool,
}

// -- Handlers -------------------------------------------------------------

pub async fn health(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let session = state.session.lock().unwrap();
    let snap = session.snapshot();

    let hostname = snap
        .meta
        .get("hostname")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let (os_name, os_version, os_id) = snap
        .os_release
        .as_ref()
        .map(|os| {
            let name = if !os.pretty_name.is_empty() {
                os.pretty_name.clone()
            } else {
                os.name.clone()
            };
            let version = deduplicate_version(&name, &os.version_id);
            (name, version, os.id.clone())
        })
        .unwrap_or_default();

    let system_type = serde_json::to_value(&snap.system_type).unwrap_or(json!("unknown"));
    let completeness = match &snap.completeness {
        Completeness::Complete => "complete",
        Completeness::Partial { .. } => "partial",
        Completeness::Incomplete { .. } => "incomplete",
    };

    let aggregate = snap.aggregate_meta.as_ref().map(|meta| {
        let variant_count =
            inspectah_refine::aggregate::variant_summary(snap, session.aggregate_context())
                .map(|s| s.paths_with_variants)
                .unwrap_or(0);
        json!({
            "host_count": meta.host_count,
            "hostnames": meta.hostnames,
            "zones_active": session.aggregate_context()
                .map(|fc| fc.zones_active).unwrap_or(false),
            "variant_count": variant_count,
            "label": meta.label,
            "merged_at": meta.merged_at,
        })
    });

    let session_is_sensitive = session.is_sensitive();

    Json(json!({
        "status": "ok",
        "host": {
            "hostname": hostname,
            "os_name": os_name,
            "os_version": os_version,
            "os_id": os_id,
            "system_type": system_type,
            "schema_version": snap.schema_version,
        },
        "completeness": completeness,
        "policy": {
            "distro_repos": DISTRO_REPOS,
        },
        "aggregate": aggregate,
        "session_is_sensitive": session_is_sensitive,
    }))
}

pub async fn get_view(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut session = state.session.lock().unwrap();
    // A staged file changed outside the API changes what the rows say.
    session.revalidate_uploads();
    let response = crate::adapter::build_web_view(&session);
    Json(serde_json::to_value(&response).unwrap())
}

/// Build `RepoGroupInfo` entries from the session's repo index and current view.
pub(crate) fn build_repo_groups(session: &RefineSession) -> Vec<RepoGroupInfo> {
    let view = session.view();
    let repo_index = session.repo_index();

    // Count visible packages per source_repo, keeping the package's recorded
    // spelling as-is -- RepoIndex and RepoId fold ASCII case internally, so
    // the lookups below match regardless of case.
    let mut repo_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for pkg in &view.packages {
        let section = pkg.entry.source_repo.clone();
        *repo_counts.entry(section).or_insert(0) += 1;
    }

    // Also include repos known to the index but not visible (0-count)
    for section_id in repo_index.packages_by_repo().keys() {
        repo_counts.entry(section_id.to_string()).or_insert(0);
    }
    // And every repo with a switch, attributed or not (§ 5.4).
    for (section_id, state) in &view.repo_states {
        if state.control != RepoControl::None {
            repo_counts.entry(section_id.clone()).or_insert(0);
        }
    }

    let mut groups: Vec<RepoGroupInfo> = repo_counts
        .into_iter()
        .map(|(section_id, package_count)| {
            let provenance = if section_id.is_empty() {
                RepoProvenance::Unknown
            } else {
                repo_index.provenance(&RepoId::new(section_id.as_str()))
            };
            let is_distro = if section_id.is_empty() {
                false
            } else {
                RepoIndex::is_distro_repo(&section_id)
            };
            let tier = RepoIndex::repo_tier(&section_id);
            // Read by `RepoIndex::repo_identity`; a group spelled as the
            // lone case variant of a section is that repo.
            let state = session.repo_state(&section_id);
            let owns = session.repo_owns(&section_id);
            let effective = session.repo_effective(&RepoId::new(section_id.as_str()));
            RepoGroupInfo {
                section_id,
                provenance,
                is_distro,
                tier,
                package_count,
                listed_count: effective.listed,
                listed_included: effective.listed_included,
                dependency_count: effective.dependencies,
                control: state.control,
                kept: state.kept,
                carriage_count: state.carriage_count,
                carriage_included: state.carriage_included,
                owns,
            }
        })
        .collect();

    // Sort: distro repos first, then by section_id
    groups.sort_by(|a, b| {
        b.is_distro
            .cmp(&a.is_distro)
            .then_with(|| a.section_id.cmp(&b.section_id))
    });

    groups
}

pub async fn apply_op(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    let entry: TimelineEntry = serde_json::from_slice(&body).map_err(|e| {
        AppError(inspectah_refine::types::RefineError::BadRequest(format!(
            "invalid timeline entry: {e}"
        )))
    })?;
    // Only the server builds a batch, for "Exclude all" (spec § 9.1): a
    // posted one is refused before any of its ops is checked.
    if let TimelineEntry::Batch { .. } = entry {
        return Err(AppError(
            inspectah_refine::types::RefineError::BatchNotAccepted,
        ));
    }
    let mut session = state.session.lock().unwrap();
    let left_unchanged = match entry {
        TimelineEntry::Op(op) => {
            session
                .apply_with_outcome(op)
                .map_err(AppError)?
                .left_unchanged
        }
        TimelineEntry::View(dir) => {
            session.apply_directive(dir).map_err(AppError)?;
            Vec::new()
        }
        TimelineEntry::Batch { .. } => unreachable!("refused above"),
    };
    // The `warn` rows a repo cascade or a group switch left unchanged, so
    // the UI can say so (spec § 9.1). Empty for every other op.
    Ok(Json(crate::web_types::OpResponse {
        view: crate::adapter::build_web_view(&session),
        left_unchanged,
    }))
}

pub async fn undo(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    // Require JSON body to make this a non-simple request (triggers CORS preflight)
    let _: serde_json::Value = serde_json::from_slice(&body).map_err(|_| {
        AppError(inspectah_refine::types::RefineError::BadRequest(
            "request body must be JSON (use {})".into(),
        ))
    })?;
    let mut session = state.session.lock().unwrap();
    session.undo().map_err(AppError)?;
    Ok(Json(
        serde_json::to_value(crate::adapter::build_web_view(&session)).unwrap(),
    ))
}

pub async fn redo(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    // Require JSON body to make this a non-simple request (triggers CORS preflight)
    let _: serde_json::Value = serde_json::from_slice(&body).map_err(|_| {
        AppError(inspectah_refine::types::RefineError::BadRequest(
            "request body must be JSON (use {})".into(),
        ))
    })?;
    let mut session = state.session.lock().unwrap();
    session.redo().map_err(AppError)?;
    Ok(Json(
        serde_json::to_value(crate::adapter::build_web_view(&session)).unwrap(),
    ))
}

pub async fn reset(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    let _: serde_json::Value = serde_json::from_slice(&body).map_err(|_| {
        AppError(inspectah_refine::types::RefineError::BadRequest(
            "request body must be JSON (use {})".into(),
        ))
    })?;
    let mut session = state.session.lock().unwrap();
    session.reset().map_err(AppError)?;
    Ok(Json(
        serde_json::to_value(crate::adapter::build_web_view(&session)).unwrap(),
    ))
}

pub async fn get_ops(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let session = state.session.lock().unwrap();
    Json(serde_json::to_value(session.timeline_history()).unwrap())
}

pub async fn get_changes(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let session = state.session.lock().unwrap();
    Json(serde_json::to_value(session.pending_changes()).unwrap())
}

pub async fn export_tarball(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<axum::response::Response, AppError> {
    // Parse generation from request body — malformed JSON → 400
    let req: TarballRequest = serde_json::from_slice(&body).map_err(|_| {
        AppError(inspectah_refine::types::RefineError::BadRequest(
            "request body must be JSON with 'generation' field".into(),
        ))
    })?;

    // Snapshot state under the lock, then release before expensive work.
    let (plan, sensitive, export_filename) = {
        let mut session = state.session.lock().unwrap();
        // A staged file changed since the client's view moves the
        // generation, so the export below refuses that view as stale.
        session.revalidate_uploads();
        // One assembly, shared with every other caller. This used to be a
        // second hand-built argument list beside the session's own, and
        // the two could drift without any test noticing. `export_plan`
        // also performs the stale-generation check this block used to
        // repeat inline.
        let plan = session.export_plan(req.generation).map_err(AppError)?;
        // Derive download filename from hostname in the snapshot, or a
        // fleet's label: a fleet's host names are each host's own record
        // (spec § 6.11), and no one of them names the fleet.
        let snapshot = session.snapshot();
        let hostname = match &snapshot.aggregate_meta {
            Some(fleet) => fleet.label.as_str(),
            None => snapshot
                .meta
                .get("hostname")
                .and_then(|v| v.as_str())
                .unwrap_or("inspectah"),
        };
        let sanitized = inspectah_pipeline::render::tarball::sanitize_hostname(hostname);
        let stem = inspectah_pipeline::render::sensitivity::export_stem(
            format!("inspectah-{sanitized}-refined"),
            snapshot,
        );
        let filename = format!("{stem}.tar.gz");
        (plan, session.is_sensitive(), filename)
    };
    // Lock is released here.

    // Export gating: require explicit acknowledgment for sensitive sessions.
    if sensitive {
        let ack = headers
            .get(ACK_SENSITIVE_HEADER)
            .or_else(|| headers.get(LEGACY_ACK_SENSITIVE_HEADER))
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if ack != "true" {
            let summary = build_sensitivity_summary(plan.projected());
            return Ok((
                StatusCode::PRECONDITION_REQUIRED,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                serde_json::to_vec(&summary).unwrap_or_default(),
            )
                .into_response());
        }
    }

    // Expensive render + tar work happens outside the lock via spawn_blocking.
    let dl_name = export_filename.clone();
    let (bytes, warnings) = tokio::task::spawn_blocking(
        move || -> Result<(Vec<u8>, Vec<ExportWarning>), inspectah_refine::types::RefineError> {
            let tempdir = tempfile::tempdir()?;
            let tarball_path = tempdir.path().join(&dl_name);
            let warnings = plan.render(&tarball_path)?;
            Ok((std::fs::read(&tarball_path)?, warnings))
        },
    )
    .await
    .map_err(|e| {
        AppError(inspectah_refine::types::RefineError::TarballError(
            e.to_string(),
        ))
    })?
    .map_err(AppError)?;

    let disposition = format!("attachment; filename=\"{export_filename}\"");
    Ok((
        StatusCode::OK,
        [
            (
                axum::http::header::CONTENT_TYPE.as_str(),
                "application/gzip".to_string(),
            ),
            (
                axum::http::header::CONTENT_DISPOSITION.as_str(),
                disposition,
            ),
            (EXPORT_WARNINGS_HEADER, warnings_header_value(&warnings)),
        ],
        bytes,
    )
        .into_response())
}

// -- User decision endpoints -----------------------------------------------

pub async fn set_local_user_delivery(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    let req: LocalUserDeliveryRequest = serde_json::from_slice(&body).map_err(|e| {
        AppError(inspectah_refine::types::RefineError::BadRequest(format!(
            "invalid local user delivery request: {e}"
        )))
    })?;
    let op = RefinementOp::SetLocalUserDelivery {
        delivery: req.delivery,
    };
    let mut session = state.session.lock().unwrap();
    session.apply(op).map_err(AppError)?;
    Ok(Json(
        serde_json::to_value(crate::adapter::build_web_view(&session)).unwrap(),
    ))
}

pub async fn user_password(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    let req: UserPasswordRequest = serde_json::from_slice(&body).map_err(|e| {
        AppError(inspectah_refine::types::RefineError::BadRequest(format!(
            "invalid user password request: {e}"
        )))
    })?;
    let pw_op = match req.choice.as_str() {
        "none" => UserPasswordOp::None {
            username: req.username,
        },
        "preserve" => {
            // Validate: snapshot must have preserved_credentials and user must
            // have a password_hash — otherwise "preserve" is an impossible state.
            let session = state.session.lock().unwrap();
            let snap = session.snapshot();
            if !snap.preserved_credentials {
                return Err(AppError(inspectah_refine::types::RefineError::BadRequest(
                    "cannot preserve password: snapshot does not contain preserved credentials"
                        .into(),
                )));
            }
            let has_hash = snap
                .users_groups
                .as_ref()
                .and_then(|ug| {
                    ug.users
                        .iter()
                        .find(|u| u.get("name").and_then(|v| v.as_str()) == Some(&req.username))
                })
                .and_then(|u| u.get("password_hash"))
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            if !has_hash {
                return Err(AppError(inspectah_refine::types::RefineError::BadRequest(
                    format!(
                        "cannot preserve password for \"{}\": user has no password hash",
                        req.username
                    ),
                )));
            }
            drop(session); // release lock before re-acquiring below
            UserPasswordOp::Preserve {
                username: req.username,
            }
        }
        "new" => {
            // Validate: hash must be provided, non-empty, and in a recognized
            // crypt(3) format ($6$, $5$, or $y$).
            let hash = req.hash.as_deref().unwrap_or("");
            if hash.is_empty() {
                return Err(AppError(inspectah_refine::types::RefineError::BadRequest(
                    "password choice \"new\" requires a non-empty \"hash\" field".into(),
                )));
            }
            if !hash.starts_with("$6$") && !hash.starts_with("$5$") && !hash.starts_with("$y$") {
                return Err(AppError(inspectah_refine::types::RefineError::BadRequest(
                    "invalid hash format: must start with $6$, $5$, or $y$ (crypt(3) format)"
                        .into(),
                )));
            }
            UserPasswordOp::New {
                username: req.username,
                hash: req.hash,
            }
        }
        other => {
            return Err(AppError(inspectah_refine::types::RefineError::BadRequest(
                format!(
                    "unknown password choice: {other} (expected \"none\", \"preserve\", or \"new\")"
                ),
            )));
        }
    };
    let op = RefinementOp::UserPassword(pw_op);
    let mut session = state.session.lock().unwrap();
    session.apply(op).map_err(AppError)?;
    Ok(Json(
        serde_json::to_value(crate::adapter::build_web_view(&session)).unwrap(),
    ))
}

// -- Language package pin handlers -----------------------------------------

pub async fn set_package_pin(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    let req: SetPackagePinRequest = serde_json::from_slice(&body).map_err(|e| {
        AppError(inspectah_refine::types::RefineError::BadRequest(format!(
            "invalid set package pin request: {e}"
        )))
    })?;
    let op = RefinementOp::SetPackagePin {
        item_id: inspectah_refine::types::ItemId::LanguagePackage {
            ecosystem: req.ecosystem,
            env_path: req.env_path,
            package: req.package,
            version: req.version,
        },
        pinned: req.pinned,
    };
    let mut session = state.session.lock().unwrap();
    session.apply(op).map_err(AppError)?;
    Ok(Json(
        serde_json::to_value(crate::adapter::build_web_view(&session)).unwrap(),
    ))
}

pub async fn set_bulk_package_pin(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    let req: SetBulkPackagePinRequest = serde_json::from_slice(&body).map_err(|e| {
        AppError(inspectah_refine::types::RefineError::BadRequest(format!(
            "invalid set bulk package pin request: {e}"
        )))
    })?;
    let op = RefinementOp::SetBulkPackagePin {
        ecosystem: req.ecosystem,
        env_path: req.env_path,
        pinned: req.pinned,
    };
    let mut session = state.session.lock().unwrap();
    session.apply(op).map_err(AppError)?;
    Ok(Json(
        serde_json::to_value(crate::adapter::build_web_view(&session)).unwrap(),
    ))
}

// -- User preview query params --------------------------------------------

#[derive(Deserialize)]
pub struct UserPreviewQuery {
    #[serde(default)]
    pub reveal: Option<bool>,
}

pub async fn user_preview(
    State(state): State<Arc<AppState>>,
    Query(params): Query<UserPreviewQuery>,
) -> impl IntoResponse {
    let session = state.session.lock().unwrap();
    let sensitive = session.is_sensitive();
    let projected = session.snapshot_projected();
    let kickstart = inspectah_pipeline::render::users::render_kickstart(&projected);
    let blueprint_toml = inspectah_pipeline::render::users::render_blueprint_toml(&projected);

    let reveal = params.reveal.unwrap_or(false);
    let (kickstart, blueprint_toml) = if sensitive && !reveal {
        (
            redact_sensitive_content(&kickstart),
            redact_sensitive_content(&blueprint_toml),
        )
    } else {
        (kickstart, blueprint_toml)
    };

    Json(json!({
        "kickstart": kickstart,
        "blueprint_toml": blueprint_toml,
        "sensitive": sensitive,
    }))
}

/// Redact crypt(3) hashes and SSH key content from rendered artifact strings.
fn redact_sensitive_content(content: &str) -> String {
    use regex::Regex;

    // Redact crypt(3) hashes: $6$..., $5$..., $y$... patterns.
    // Matches the full hash from the $ prefix through the hash characters.
    let crypt_re = Regex::new(r#"\$(?:6|5|y)\$[^\s'""]+"#).expect("crypt regex");
    let result = crypt_re.replace_all(content, "<REDACTED>");

    // Redact SSH key base64 blobs, keeping the key type prefix.
    // Matches: ssh-rsa AAAA..., ssh-ed25519 AAAA..., ecdsa-sha2-nistp256 AAAA..., etc.
    let ssh_re =
        Regex::new(r#"((?:ssh-(?:rsa|ed25519|dss)|ecdsa-sha2-nistp(?:256|384|521))\s+)\S+"#)
            .expect("ssh regex");
    let result = ssh_re.replace_all(&result, "${1}<REDACTED>");

    result.into_owned()
}

/// Build a summary of why the session is considered sensitive.
fn build_sensitivity_summary(snap: &InspectionSnapshot) -> serde_json::Value {
    let mut reasons = Vec::new();
    if snap.sensitive_snapshot {
        reasons.push("snapshot contains sensitive data".to_string());
    }
    // The same clauses the scan's unmanaged notice and the export header
    // carry, which `RefineSession::is_sensitive` counts as sensitive.
    reasons.extend(inspectah_pipeline::render::unmanaged::unmanaged_redaction_reasons(snap));
    if let Some(ug) = &snap.users_groups {
        for user in &ug.users {
            let name = user
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let choice = user
                .get("password_choice")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let has_hash = user
                .get("password_hash")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            if choice == "new" && has_hash {
                reasons.push(format!("user \"{name}\" has a new password hash"));
            }
        }
    }
    json!({
        "error": "session contains sensitive data. Set x-ack-sensitive: true to export",
        "sensitivity_summary": reasons,
    })
}

// -- Batch toggle ---------------------------------------------------------

#[derive(Deserialize)]
pub struct BatchTogglePayload {
    pub include: bool,
}

/// Exclude every decided row of a named section group, or of one triage
/// section, as one batch: "Exclude all" (spec § 9.1, decision 46).
///
/// Locked and informational rows get no op. A slug that resolves to no op
/// is refused with 422, as an op on an advisory row is: there is nothing
/// to exclude, so success would announce a change that did not happen.
/// Returns the updated view response. Reference-only groups (network,
/// storage, secrets) return 404: no batch operations allowed.
pub async fn batch_toggle_group(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(group_slug): axum::extract::Path<String>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    let payload: BatchTogglePayload = serde_json::from_slice(&body).map_err(|e| {
        AppError(inspectah_refine::types::RefineError::BadRequest(format!(
            "invalid batch toggle payload: {e}"
        )))
    })?;

    // "Exclude all" is the only bulk action (spec § 9.1, decision 46): an
    // include is refused on every slug, before the slug is looked up or
    // any op is built.
    if payload.include {
        return Err(AppError(
            inspectah_refine::types::RefineError::BulkIncludeNotAccepted,
        ));
    }

    let mut session = state.session.lock().unwrap();
    let ops = batch_exclude_ops(session.snapshot(), &group_slug).map_err(AppError)?;
    if ops.is_empty() {
        return Err(AppError(
            inspectah_refine::types::RefineError::AdvisoryNotToggleable(format!(
                "no row in {group_slug} takes a decision"
            )),
        ));
    }

    // Apply all ops as a single batch so undo reverses the entire operation.
    session.apply_batch(ops).map_err(AppError)?;

    Ok(Json(
        serde_json::to_value(crate::adapter::build_web_view(&session)).unwrap(),
    ))
}

/// Every slug "Exclude all" accepts, with the number of rows it would
/// exclude: each group with actionable sections, and each triage section
/// of one. The view sends it so the sidebar offers the action only where
/// it has a row to exclude; a count is the length of the batch
/// [`batch_exclude_ops`] builds, so the menu and the handler cannot
/// disagree.
pub(crate) fn batch_exclude_targets(
    snap: &inspectah_core::snapshot::InspectionSnapshot,
) -> std::collections::BTreeMap<String, usize> {
    use inspectah_pipeline::section_group::SectionGroup;
    SectionGroup::all_in_order()
        .iter()
        .filter(|g| g.has_actionable_sections())
        .flat_map(|g| {
            std::iter::once(g.slug().to_string()).chain(
                g.member_sections()
                    .iter()
                    .filter(|s| s.is_triage)
                    .map(|s| s.id.to_string()),
            )
        })
        .map(|slug| {
            let count = batch_exclude_ops(snap, &slug).map_or(0, |ops| ops.len());
            (slug, count)
        })
        .collect()
}

/// The exclusions "Exclude all" on `group_slug` records: one per decided
/// row of the group, or of the triage section the slug names. An unknown
/// slug and a reference-only group are refused with `NotFound`.
pub(crate) fn batch_exclude_ops(
    snap: &inspectah_core::snapshot::InspectionSnapshot,
    group_slug: &str,
) -> Result<Vec<inspectah_refine::types::RefinementOp>, inspectah_refine::types::RefineError> {
    use inspectah_pipeline::section_group::SectionGroup;

    // Lookup by group slug first, then fall back to per-section ID.
    // Per-section slugs (e.g. "config") let the sidebar anchor the batch
    // menu on individual triage sections within a multi-section group.
    let group = SectionGroup::all_in_order()
        .iter()
        .find(|g| g.slug() == group_slug)
        .copied();

    // If no group matched, check if this is a per-section slug
    let section_only: Option<&str> = if group.is_none() {
        let is_known_section = SectionGroup::all_in_order().iter().any(|g| {
            g.has_actionable_sections()
                && g.member_sections()
                    .iter()
                    .any(|s| s.id == group_slug && s.is_triage)
        });
        if is_known_section {
            Some(group_slug)
        } else {
            None
        }
    } else {
        None
    };

    if group.is_none() && section_only.is_none() {
        return Err(inspectah_refine::types::RefineError::NotFound(format!(
            "unknown batch toggle group: {group_slug}"
        )));
    }

    // Reject reference-only groups
    if let Some(g) = group
        && !g.has_actionable_sections()
    {
        return Err(inspectah_refine::types::RefineError::NotFound(format!(
            "batch toggle not supported for reference-only group: {group_slug}"
        )));
    }

    // An exclusion of every decided row in the group: a locked or
    // informational row offers no decision, so it gets no op.
    let mut ops: Vec<inspectah_refine::types::RefinementOp> = Vec::new();

    // Determine which group to use — per-section maps to its parent group
    let effective_group = group.unwrap_or_else(|| SectionGroup::for_section(section_only.unwrap()));

    match effective_group {
        SectionGroup::Packages => {
            if let Some(ref rpm) = snap.rpm {
                for pkg in &rpm.packages_added {
                    if !pkg.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::Package {
                            name: pkg.name.clone(),
                            arch: pkg.arch.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
            }
        }
        SectionGroup::SystemConfig => {
            // Per-section filtering: when a section slug is provided,
            // only toggle items belonging to that section.
            let include_config = section_only.is_none()
                || section_only == Some("config")
                || section_only == Some("configs");
            let include_tuning = section_only.is_none() || section_only == Some("system_tuning");
            let include_selinux = section_only.is_none() || section_only == Some("selinux");

            // Config files
            if include_config && let Some(ref config) = snap.config {
                for file in &config.files {
                    if !file.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::Config {
                            path: file.path.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
            }
            // System Tuning: the tuned row, which exists only when a profile
            // is active, and every decided kernel argument row, on a single
            // host and a fleet, whose selections the exclusion leaves
            // (kernel argument rows spec § 6.6). Kernel & Boot holds no
            // decision row (loaded modules are inventory and carry no op).
            if include_tuning && let Some(ref kernel) = snap.kernel_boot {
                if !kernel.tuned_active.is_empty() && kernel.tuned_disposition.is_decided() {
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::TunedSelection,
                        include: false,
                        acknowledged: false,
                    });
                }
                for tally in &kernel.argument_tallies {
                    if !tally.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::KernelArgument {
                            name: tally.name.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
            }
            // SELinux ports
            if include_selinux && let Some(ref selinux) = snap.selinux {
                for port in &selinux.port_labels {
                    if !port.disposition.is_decided() {
                        continue;
                    }
                    let protocol_port = inspectah_refine::session::port_label_key(port);
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::SelinuxPort { protocol_port },
                        include: false,
                        acknowledged: false,
                    });
                }
                // Every keyed, decided file-context rule, a `warn` one
                // included (spec § 9.1). An unparsed line has no key and
                // no decision.
                for rule in &selinux.fcontext_rules {
                    let Some(key) = rule.key() else { continue };
                    if !rule.disposition().is_some_and(|d| d.is_decided()) {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::FcontextRule { key },
                        include: false,
                        acknowledged: false,
                    });
                }
            }
        }
        SectionGroup::Services => {
            // Per-section filtering, as for System Configuration: the
            // sidebar sends a section id, and only that section's rows move.
            let include_units = section_only.is_none() || section_only == Some("units");
            let include_containers = section_only.is_none() || section_only == Some("containers");
            let include_scheduled =
                section_only.is_none() || section_only == Some("scheduled_tasks");

            // Service state changes and drop-ins, both rows of Systemd units
            if include_units && let Some(ref svc) = snap.units {
                for sc in &svc.state_changes {
                    if !sc.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::Unit {
                            unit: sc.unit().name().clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
                // Drop-ins
                for di in &svc.drop_ins {
                    if !di.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::DropIn {
                            path: di.path.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
            }
            // Containers (quadlets, flatpaks)
            if include_containers && let Some(ref containers) = snap.containers {
                for quadlet in &containers.quadlet_units {
                    if !quadlet.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::Quadlet {
                            path: quadlet.path.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
                for flatpak in &containers.flatpak_apps {
                    if !flatpak.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::Flatpak {
                            app_id: flatpak.app_id.clone(),
                            remote: flatpak.remote.clone(),
                            branch: flatpak.branch.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
            }
            // Scheduled tasks
            if include_scheduled && let Some(ref sched) = snap.scheduled_tasks {
                // A cron job that generates no unit, and an at job, carry
                // nothing into the image, so their operations are refused
                // (§ 8) and the toggle leaves them out.
                for cron in &sched.cron_jobs {
                    if !cron.disposition.is_decided()
                        || !sched
                            .generated_timer_units
                            .iter()
                            .any(|u| u.generated_from(&cron.path))
                    {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::CronJob {
                            path: cron.path.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
                for gen_timer in &sched.generated_timer_units {
                    if !gen_timer.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::GeneratedTimer {
                            name: gen_timer.name.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
            }
        }
        // Users and user groups have no op that excludes them: a user's
        // delivery is the users section's own switch. `ItemId::Group` names
        // a package group, so a user group's name must not become one.
        SectionGroup::Identity => {}
        SectionGroup::Software => {
            // Per-section filtering: a language environment is a row of
            // Language Packages, every other non-RPM item one of Non-RPM
            // Software.
            let include_nonrpm = section_only.is_none() || section_only == Some("non_rpm_software");
            let include_language =
                section_only.is_none() || section_only == Some("language_packages");
            let include_unmanaged =
                section_only.is_none() || section_only == Some("unmanaged_files");

            // Non-RPM software (includes language packages)
            if let Some(ref nonrpm) = snap.non_rpm_software {
                for item in &nonrpm.items {
                    if !item.disposition.is_decided() {
                        continue;
                    }
                    // Language environments by the identity their rows use
                    if let Some(ecosystem) =
                        inspectah_pipeline::render::language_packages::language_ecosystem(item)
                    {
                        if !include_language {
                            continue;
                        }
                        ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                            item_id: inspectah_refine::types::ItemId::LanguageEnv {
                                ecosystem: ecosystem.to_string(),
                                path: item.path.clone(),
                            },
                            include: false,
                            acknowledged: false,
                        });
                    } else if include_nonrpm {
                        ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                            item_id: inspectah_refine::types::ItemId::NonRpm(item.identity()),
                            include: false,
                            acknowledged: false,
                        });
                    }
                }
            }
            // Unmanaged files
            if include_unmanaged && let Some(ref unmanaged) = snap.unmanaged_files {
                for file in &unmanaged.items {
                    if !file.disposition.is_decided() {
                        continue;
                    }
                    ops.push(inspectah_refine::types::RefinementOp::SetInclude {
                        item_id: inspectah_refine::types::ItemId::UnmanagedFile {
                            path: file.path.clone(),
                        },
                        include: false,
                        acknowledged: false,
                    });
                }
            }
        }
        // Reference-only groups are already rejected above
        SectionGroup::Network | SectionGroup::Storage | SectionGroup::Secrets => {
            unreachable!("reference-only groups rejected earlier")
        }
    }

    Ok(ops)
}

// -- Group metadata endpoint ----------------------------------------------

pub async fn get_groups() -> impl IntoResponse {
    use inspectah_pipeline::section_group::SectionGroup;

    let groups: Vec<crate::web_types::GroupMetaDto> = SectionGroup::all_in_order()
        .iter()
        .map(|g| {
            let sections = g
                .member_sections()
                .iter()
                .map(|s| crate::web_types::SectionMetaDto {
                    id: s.id.to_string(),
                    label: s.label.map(str::to_string),
                    is_triage: s.is_triage,
                })
                .collect();
            crate::web_types::GroupMetaDto {
                slug: g.slug().to_string(),
                label: g.label().to_string(),
                sections,
                has_actionable_sections: g.has_actionable_sections(),
            }
        })
        .collect();
    Json(json!(groups))
}

// -- New Phase 4 endpoints ------------------------------------------------

pub async fn get_sections(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let session = state.session.lock().unwrap();
    Json(crate::adapter::build_web_sections(&session.reference()))
}

pub async fn mark_viewed(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AppError> {
    let req: ViewedRequest = serde_json::from_slice(&body).map_err(|e| {
        AppError(inspectah_refine::types::RefineError::BadRequest(format!(
            "invalid viewed request: {e}"
        )))
    })?;
    let mut session = state.session.lock().unwrap();
    session.mark_viewed(&req.id).map_err(AppError)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_viewed(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let session = state.session.lock().unwrap();
    let ids: Vec<&str> = session.viewed_ids().iter().map(|s| s.as_str()).collect();
    Json(json!({ "ids": ids }))
}

#[cfg(test)]
mod tests {
    /// A carried unit from the vendor directory, owned as given.
    fn test_carried_unit(
        name: inspectah_core::types::units::UnitName,
        owning_package: Option<String>,
    ) -> inspectah_core::types::units::CarriedUnit {
        use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
        let fragment = UnitFragment::Vendor {
            file: name.clone(),
            owning_package,
        };
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried")
    }

    use super::*;
    use inspectah_core::types::completeness::{Completeness, InspectorId};
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};
    use inspectah_core::types::{Disposition, ReportAdvisory};
    use inspectah_refine::types::RepoTier;

    fn empty_snapshot() -> InspectionSnapshot {
        InspectionSnapshot::new()
    }

    // -- Fix 1: Health completeness wire shape ---------------------------------

    #[test]
    fn health_completeness_complete_is_string() {
        let mut snap = empty_snapshot();
        snap.completeness = Completeness::Complete;
        let val = serde_json::to_value(&snap.completeness).unwrap();
        // The raw serde produces an object, NOT what the wire contract wants.
        // Verify our match-based conversion produces a flat string.
        let wire = match &snap.completeness {
            Completeness::Complete => "complete",
            Completeness::Partial { .. } => "partial",
            Completeness::Incomplete { .. } => "incomplete",
        };
        assert_eq!(wire, "complete");
        // Confirm serde would NOT produce the right shape on its own
        assert!(val.is_object(), "raw serde produces object, not string");
    }

    #[test]
    fn health_completeness_partial_is_string() {
        let snap_completeness = Completeness::Partial {
            degraded_sections: vec![InspectorId::Rpm],
            reason: "timeout".into(),
        };
        let wire = match &snap_completeness {
            Completeness::Complete => "complete",
            Completeness::Partial { .. } => "partial",
            Completeness::Incomplete { .. } => "incomplete",
        };
        assert_eq!(wire, "partial");
    }

    #[test]
    fn health_completeness_incomplete_is_string() {
        let snap_completeness = Completeness::Incomplete {
            failed_sections: vec![InspectorId::Network],
            degraded_sections: vec![],
            reason: "crash".into(),
        };
        let wire = match &snap_completeness {
            Completeness::Complete => "complete",
            Completeness::Partial { .. } => "partial",
            Completeness::Incomplete { .. } => "incomplete",
        };
        assert_eq!(wire, "incomplete");
    }

    // -- Health endpoint includes policy.distro_repos -------------------------

    #[test]
    fn health_includes_policy_distro_repos() {
        let snap = empty_snapshot();
        let session = RefineSession::new(snap);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });

        // Call the health handler synchronously via tokio runtime
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(async {
            let Json(val) = health(State(state)).await;
            val
        });

        let policy = result.get("policy").expect("response should have policy");
        let distro_repos = policy
            .get("distro_repos")
            .expect("policy should have distro_repos")
            .as_array()
            .expect("distro_repos should be an array");

        assert!(!distro_repos.is_empty(), "distro_repos should not be empty");
        let repo_strs: Vec<&str> = distro_repos.iter().map(|v| v.as_str().unwrap()).collect();
        assert!(repo_strs.contains(&"baseos"));
        assert!(repo_strs.contains(&"appstream"));
    }

    // -- View response includes repo_groups -----------------------------------

    #[test]
    fn view_response_includes_repo_groups() {
        let mut snap = empty_snapshot();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "kernel".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "baseos".into(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "custom-tool".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "epel".into(),
                    ..Default::default()
                },
            ],
            repo_files: vec![RepoFile {
                path: "/etc/yum.repos.d/redhat.repo".into(),
                content: "[appstream]\nname=AppStream\nbaseurl=http://example.invalid/appstream\ngpgcheck=1\n[baseos]\nname=BaseOS\nbaseurl=http://example.invalid/baseos\ngpgcheck=1"
                    .into(),
                ..Default::default()
            }],
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let groups = build_repo_groups(&session);

        // Should have entries for appstream, baseos, and epel
        assert!(
            groups.len() >= 3,
            "expected at least 3 repo groups, got {}",
            groups.len()
        );

        let appstream = groups
            .iter()
            .find(|g| g.section_id == "appstream")
            .expect("should have appstream group");
        assert!(appstream.is_distro);
        assert_eq!(appstream.provenance, RepoProvenance::Verified);
        assert_eq!(appstream.tier, RepoTier::Distro);
        assert!(appstream.kept);

        let baseos = groups
            .iter()
            .find(|g| g.section_id == "baseos")
            .expect("should have baseos group");
        assert!(baseos.is_distro);
        assert_eq!(baseos.tier, RepoTier::Distro);

        let epel = groups
            .iter()
            .find(|g| g.section_id == "epel")
            .expect("should have epel group");
        assert!(!epel.is_distro);
        assert_eq!(epel.tier, RepoTier::ThirdParty);
        // epel has packages but no section on the host -> Stale
        assert_eq!(epel.provenance, RepoProvenance::Stale);
        assert!(epel.kept);
    }

    #[test]
    fn view_response_repo_groups_distro_sorted_first() {
        let mut snap = empty_snapshot();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "zsh".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "epel".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let groups = build_repo_groups(&session);

        // Distro repos should come before non-distro
        let first_non_distro = groups.iter().position(|g| !g.is_distro);
        let last_distro = groups.iter().rposition(|g| g.is_distro);
        if let (Some(fnd), Some(ld)) = (first_non_distro, last_distro) {
            assert!(
                ld < fnd,
                "distro repos should be sorted before non-distro repos"
            );
        }
    }

    #[test]
    fn apply_exclude_repo_via_op_endpoint() {
        use inspectah_core::baseline::BaselineData;
        use inspectah_core::types::rpm::RepoFile;
        use inspectah_refine::types::RefinementOp;

        // Build snapshot with packages from multiple repos including epel
        let mut snap = empty_snapshot();
        // Against the empty base these packages normalize to the Site
        // bucket, defaulting to included (no `leaf_packages` means every
        // Site package defaults to leaf), so the exclude op below changes
        // something under the § 3.2 member-based rule and exercises the op
        // endpoint this test is for.
        snap.baseline = BaselineData {
            image_digest: "sha256:test".into(),
            packages: Default::default(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "appstream".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "epel-release".into(),
                    arch: "noarch".into(),
                    state: PackageState::Added,
                    source_repo: "epel".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            repo_files: vec![
                RepoFile {
                    path: "/etc/yum.repos.d/centos.repo".into(),
                    content: "[baseos]\nname=CentOS BaseOS\n\n[appstream]\nname=CentOS AppStream\n"
                        .into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                RepoFile {
                    path: "/etc/yum.repos.d/epel.repo".into(),
                    content: "[epel]\nname=EPEL 9\n".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });

        let mut session = RefineSession::new(snap);

        // Apply SetInclude (exclude repo) via the op API
        let op = RefinementOp::SetInclude {
            item_id: inspectah_refine::types::ItemId::Repo {
                path: "epel".into(),
            },
            include: false,
            acknowledged: false,
        };
        session
            .apply(op)
            .expect("SetInclude exclude repo should succeed");

        // Verify epel packages are now excluded
        let view = session.view();
        let epel_pkg = view
            .packages
            .iter()
            .find(|p| p.entry.name == "epel-release");
        assert!(epel_pkg.is_some(), "epel-release should still be in view");
        assert!(
            !epel_pkg.unwrap().entry.disposition.is_included(),
            "epel-release should be excluded"
        );

        // Verify repo groups reflect the exclusion
        let groups = build_repo_groups(&session);
        let epel_group = groups.iter().find(|g| g.section_id == "epel");
        assert!(epel_group.is_some(), "epel group should exist");
        assert!(!epel_group.unwrap().kept, "epel group should be disabled");
    }

    // -- deduplicate_version tests -------------------------------------------

    #[test]
    fn dedup_version_exact_suffix() {
        // CentOS Stream 9 + 9 → empty (already in name)
        assert_eq!(deduplicate_version("CentOS Stream 9", "9"), "");
    }

    #[test]
    fn dedup_version_inside_with_parens() {
        // Fedora Linux 41 (Server Edition) + 41 → empty
        assert_eq!(
            deduplicate_version("Fedora Linux 41 (Server Edition)", "41"),
            ""
        );
    }

    #[test]
    fn dedup_version_rhel_9_exact() {
        // RHEL 9.4 (Plow) + 9.4 → empty
        assert_eq!(
            deduplicate_version("Red Hat Enterprise Linux 9.4 (Plow)", "9.4"),
            ""
        );
    }

    #[test]
    fn dedup_version_rhel_10_minor() {
        // RHEL 10 + 10.2 → "(10.2)" — major in name, minor is new info
        assert_eq!(
            deduplicate_version("Red Hat Enterprise Linux 10", "10.2"),
            "(10.2)"
        );
    }

    #[test]
    fn dedup_version_rhel_10_codename_minor() {
        // RHEL 10 (Coughlan) + 10.2 → "(10.2)"
        assert_eq!(
            deduplicate_version("Red Hat Enterprise Linux 10 (Coughlan)", "10.2"),
            "(10.2)"
        );
    }

    #[test]
    fn dedup_version_no_overlap() {
        // Name has no version at all → pass through
        assert_eq!(
            deduplicate_version("Red Hat Enterprise Linux", "10.2"),
            "10.2"
        );
    }

    #[test]
    fn dedup_version_empty() {
        assert_eq!(deduplicate_version("CentOS Stream 9", ""), "");
    }

    #[test]
    fn dedup_version_no_false_positive_on_partial_digit() {
        // "19" should not match version "9" — word boundary check
        assert_eq!(deduplicate_version("Build19 Linux", "9"), "9");
    }

    #[test]
    fn dedup_version_rhel_9_with_minor() {
        // RHEL 9 + 9.4 → "(9.4)" — major in name, minor adds info
        assert_eq!(
            deduplicate_version("Red Hat Enterprise Linux 9", "9.4"),
            "(9.4)"
        );
    }

    #[test]
    fn dedup_version_bazzite_current() {
        // Bazzite 44 (FROM Fedora Kinoite) + 44 → empty
        assert_eq!(
            deduplicate_version("Bazzite 44 (FROM Fedora Kinoite)", "44"),
            ""
        );
    }

    #[test]
    fn dedup_version_bazzite_old_format() {
        // Old UBlue format: version embedded in date-stamped string
        assert_eq!(
            deduplicate_version("Fedora Linux 40.20240621.0 (Bazzite)", "40"),
            ""
        );
    }

    #[test]
    fn dedup_version_aurora() {
        assert_eq!(
            deduplicate_version("Aurora 44 (FROM Fedora Kinoite)", "44"),
            ""
        );
    }

    #[test]
    fn dedup_version_bluefin() {
        assert_eq!(
            deduplicate_version(
                "Bluefin (Version: 41.20250209.1 / FROM Fedora Silverblue 41)",
                "41"
            ),
            ""
        );
    }

    #[test]
    fn dedup_version_bluefin_lts() {
        // Bluefin LTS is built on CentOS Stream 10
        assert_eq!(
            deduplicate_version("Bluefin LTS 10 (FROM CentOS Stream 10)", "10"),
            ""
        );
    }

    /// Parse a rendered header back into entries.
    fn parse_header(rendered: &str) -> Vec<ExportWarning> {
        serde_json::from_str(rendered).unwrap()
    }

    /// The export warnings header stays inside what a browser or proxy
    /// will carry, however many packages a snapshot demotes.
    #[test]
    fn warnings_header_value_caps_an_attacker_sized_list() {
        assert_eq!(warnings_header_value(&[]), "[]");
        assert_eq!(
            warnings_header_value(&[ExportWarning::failure("a.noarch: x")]),
            r#"[{"kind":"failure","text":"a.noarch: x"}]"#
        );

        // Exactly at the cap: no summary element.
        let at_cap: Vec<ExportWarning> = (0..MAX_HEADER_WARNINGS)
            .map(|i| ExportWarning::failure(format!("p{i}.noarch")))
            .collect();
        let rendered = warnings_header_value(&at_cap);
        assert!(!rendered.contains("more"), "{rendered}");
        assert_eq!(parse_header(&rendered), at_cap);

        // One over, and a thousand over: the cap plus one summary either
        // way, and the summary counts what it dropped.
        for total in [MAX_HEADER_WARNINGS + 1, MAX_HEADER_WARNINGS + 1000] {
            let many: Vec<ExportWarning> = (0..total)
                .map(|i| ExportWarning::failure(format!("p{i}.noarch")))
                .collect();
            let rendered = warnings_header_value(&many);
            let parsed = parse_header(&rendered);
            assert_eq!(parsed.len(), MAX_HEADER_WARNINGS + 1, "{total}");
            assert_eq!(
                parsed.last().unwrap(),
                &ExportWarning::failure(format!("...and {} more", total - MAX_HEADER_WARNINGS)),
                "{total}"
            );
            // Comfortably under the 8 KB a proxy may drop at.
            assert!(rendered.len() < 4096, "{total}: {} bytes", rendered.len());
        }
    }

    /// Long entries (a fleet's account lines state their consequence in
    /// full, about 900 bytes each) are bounded by size as well as by
    /// count: the header keeps a leading run of whole entries under
    /// [`MAX_HEADER_BYTES`], stays valid JSON, and its tail counts every
    /// entry left out. The list it was given stays complete; the CLI
    /// prints all of it.
    #[test]
    fn warnings_header_value_bounds_long_entries_by_size() {
        let long = |i: usize| ExportWarning::notice(format!("account {i}: {}", "x".repeat(900)));
        for total in [8, 19, 60] {
            let many: Vec<ExportWarning> = (0..total).map(long).collect();
            let rendered = warnings_header_value(&many);
            assert!(
                rendered.len() <= MAX_HEADER_BYTES,
                "{total}: {} bytes",
                rendered.len()
            );
            let parsed = parse_header(&rendered);
            let (tail, shown) = parsed.split_last().expect("a tail");
            assert!(!shown.is_empty(), "{total}: some entries fit");
            assert_eq!(shown, &many[..shown.len()], "{total}: a leading run, whole");
            assert_eq!(
                tail,
                &ExportWarning::notice(format!("...and {} more", total - shown.len())),
                "{total}"
            );
        }

        // Entries that fit are all carried, with no tail.
        let few: Vec<ExportWarning> = (0..3).map(long).collect();
        assert_eq!(parse_header(&warnings_header_value(&few)), few);

        // One entry too long for the header on its own still gives a
        // valid header that says it was left out.
        let huge = [ExportWarning::failure("y".repeat(MAX_HEADER_BYTES * 2))];
        assert_eq!(
            parse_header(&warnings_header_value(&huge)),
            vec![ExportWarning::failure("...and 1 more")]
        );
    }

    /// Serialize and parse back: both kinds, in order, and a tail whose
    /// kind is the most serious kind among the entries it stands for.
    #[test]
    fn warnings_header_value_round_trips_both_kinds_and_the_tail() {
        let notice = ExportWarning::notice("2 packages are not carried");
        let mixed: Vec<ExportWarning> = std::iter::once(notice.clone())
            .chain((0..MAX_HEADER_WARNINGS).map(|i| ExportWarning::failure(format!("p{i}"))))
            .collect();
        let rendered = warnings_header_value(&mixed);
        assert!(
            rendered.starts_with(r#"[{"kind":"notice","text":"2 packages are not carried"}"#),
            "{rendered}"
        );
        let parsed = parse_header(&rendered);
        assert_eq!(
            &parsed[..MAX_HEADER_WARNINGS],
            &mixed[..MAX_HEADER_WARNINGS]
        );
        assert_eq!(
            parsed[MAX_HEADER_WARNINGS],
            ExportWarning::failure("...and 1 more"),
            "a dropped failure makes the tail a failure"
        );

        // Only notices dropped: the tail is a notice.
        let notices: Vec<ExportWarning> = (0..MAX_HEADER_WARNINGS + 2)
            .map(|i| ExportWarning::notice(format!("n{i}")))
            .collect();
        let parsed = parse_header(&warnings_header_value(&notices));
        assert_eq!(
            parsed.last().unwrap(),
            &ExportWarning::notice("...and 2 more")
        );

        // A dropped failure behind dropped notices still makes it a failure.
        let mut late_failure = notices.clone();
        late_failure.push(ExportWarning::failure("late"));
        let parsed = parse_header(&warnings_header_value(&late_failure));
        assert_eq!(
            parsed.last().unwrap(),
            &ExportWarning::failure("...and 3 more")
        );
        assert!(
            parsed[..MAX_HEADER_WARNINGS]
                .iter()
                .all(|w| w.kind() == ExportWarningKind::Notice)
        );
    }

    /// A keyed entry rides among text entries: it round-trips whole, and
    /// the size cap counts its serialized bytes, so a text entry after it
    /// that fills the header to the byte fits, and one byte more does not.
    #[test]
    fn warnings_header_value_carries_keyed_entries() {
        use inspectah_pipeline::export_warning::ExportMessage;
        let keyed =
            ExportWarning::notice_message(ExportMessage::ImageHoldsKeptSshKeys { users: 2 });
        let mixed = vec![
            ExportWarning::notice("counts"),
            keyed.clone(),
            ExportWarning::notice("after"),
        ];
        let rendered = warnings_header_value(&mixed);
        assert!(
            rendered.contains(r#"{"kind":"notice","key":"image_holds_kept_ssh_keys","users":2}"#),
            "{rendered}"
        );
        assert_eq!(parse_header(&rendered), mixed);

        // `[`, the keyed entry and its comma, the filler and its comma.
        let keyed_bytes = serde_json::to_string(&keyed).unwrap().len() + 1;
        let empty_bytes = serde_json::to_string(&ExportWarning::notice(""))
            .unwrap()
            .len()
            + 1;
        let room = MAX_HEADER_BYTES - 2 - keyed_bytes - empty_bytes;
        let fits = vec![keyed.clone(), ExportWarning::notice("x".repeat(room))];
        assert_eq!(parse_header(&warnings_header_value(&fits)), fits);
        let over = vec![keyed.clone(), ExportWarning::notice("x".repeat(room + 1))];
        assert_eq!(
            parse_header(&warnings_header_value(&over)),
            vec![keyed, ExportWarning::notice("...and 1 more")]
        );
    }

    /// Exactly which layer closes which byte.
    ///
    /// The doc on [`EXPORT_WARNINGS_HEADER`] first credited
    /// `sanitize_package_id` for all of it, which was too much. The
    /// correction offered -- that `serde_json::to_string` escapes every
    /// control character -- is too little: it escapes the C0 range, so
    /// CR and LF are closed before the sanitizer is consulted, but it
    /// passes DEL and every non-ASCII char through raw, and
    /// `HeaderValue` rejects both. So the sanitizer is load-bearing for
    /// those two, not merely a second layer. Pinned here because the
    /// division is the reason a snapshot-named string is allowed into a
    /// header at all. The kind is a fixed lowercase word and adds no
    /// bytes of its own to either half.
    #[test]
    fn warnings_header_value_escapes_c0_and_leaves_the_rest_to_the_sanitizer() {
        // The half serde_json owns: header injection.
        let rendered = warnings_header_value(&[ExportWarning::failure("a\r\nX-Evil: 1")]);
        assert!(
            !rendered.contains('\r') && !rendered.contains('\n'),
            "{rendered}"
        );
        assert!(rendered.contains("\\r\\n"), "{rendered}");
        assert_eq!(
            parse_header(&rendered)[0].text().expect("a text entry"),
            "a\r\nX-Evil: 1"
        );

        // The half it does not own. If this ever starts failing,
        // serde_json got stricter and the note above needs revising --
        // it does not mean the sanitizer became unnecessary.
        let raw = warnings_header_value(&[
            ExportWarning::failure("b\u{7f}c"),
            ExportWarning::notice("d\u{20ac}e"),
        ]);
        assert!(raw.contains('\u{7f}'), "serde_json passes DEL through");
        assert!(
            raw.contains('\u{20ac}'),
            "serde_json passes non-ASCII through"
        );
        assert!(
            axum::http::HeaderValue::from_str(&raw).is_err(),
            "a header value may not carry either, so the sanitizer must"
        );

        // What the export actually produces, having been through it.
        let real = warnings_header_value(&[ExportWarning::failure(
            "epel-release.noarch: staged RPM not verified",
        )]);
        assert!(axum::http::HeaderValue::from_str(&real).is_ok(), "{real}");
    }

    /// Structural test: ensure the ACK_SENSITIVE_HEADER constant stays in sync
    /// with the CORS allow-headers configuration in lib.rs.
    ///
    /// This is a compile-time contract enforced at test-time. If the header
    /// name changes in one place, this test will fail until both are updated.
    #[test]
    fn test_ack_sensitive_header_cors_sync() {
        // The constant used in handlers must match what's configured in CORS.
        // lib.rs references handlers::ACK_SENSITIVE_HEADER, so this test verifies
        // the constant is properly exposed and has the expected value.
        assert_eq!(
            ACK_SENSITIVE_HEADER, "x-ack-sensitive",
            "ACK_SENSITIVE_HEADER constant must match CORS configuration"
        );

        // Verify the legacy header constant exists and is distinct
        assert_eq!(
            LEGACY_ACK_SENSITIVE_HEADER, "x-acknowledge-sensitive",
            "Legacy header name must be preserved for backward compatibility"
        );
    }

    // -- Containerfile advisory exclusion contract ----------------------------

    /// Verify the Containerfile contract: Actionable { include: true } items
    /// are included, Advisory/Inventory items are excluded, and
    /// Actionable { include: false } items are excluded.
    #[test]
    fn should_include_in_containerfile_contract() {
        use inspectah_core::types::finding::AdvisoryType;
        use inspectah_refine::session::should_include_in_containerfile;

        // Actionable included → true
        assert!(should_include_in_containerfile(&Disposition::included()));

        // Actionable excluded → false
        assert!(!should_include_in_containerfile(&Disposition::excluded()));

        // Advisory → false (regardless of type)
        assert!(!should_include_in_containerfile(
            &Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::ContentNotCaptured,
                    "content over the size cap"
                ))
            }
        ));
        assert!(!should_include_in_containerfile(
            &Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::CrossTreeSymlink,
                    "symlink crosses tree boundary"
                ))
            }
        ));
        assert!(!should_include_in_containerfile(
            &Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::Modernization,
                    "xinetd is deprecated"
                ))
            }
        ));

        // Inventory → false (network items are informational only)
        assert!(!should_include_in_containerfile(
            &Disposition::informational()
        ));
    }

    /// Verify the view response reports a full shadow on its drop-in row,
    /// and that the unit's state change row carries no copy of it.
    #[test]
    fn view_response_carries_shadow_fields_on_the_drop_in() {
        use inspectah_core::types::ShadowType;
        use inspectah_core::types::units::{
            PresetDefault, SystemdDropIn, UnitSection as SvcSection, UnitState, UnitStateChange,
        };

        let mut snap = empty_snapshot();
        snap.units = Some(SvcSection {
            state_changes: vec![
                UnitStateChange::new(
                    test_carried_unit(
                        "sshd.service".to_owned().try_into().unwrap(),
                        Some("openssh-server".into()),
                    ),
                    UnitState::Enabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap(),
            ],
            drop_ins: vec![SystemdDropIn {
                unit: "sshd.service".into(),
                path: "/etc/systemd/system/sshd.service".into(),
                content: "[Service]\nExecStart=...".into(),
                disposition: Disposition::included(),
                shadow_type: Some(ShadowType::FullShadow),
                ..Default::default()
            }],
            inventory: vec![],
            mount_findings: Vec::new(),
            manual_links: Vec::new(),
            undetermined_installs: Vec::new(),
            default_target: None,
            enabled_on_any_host: Vec::new(),
        });

        let session = RefineSession::new(snap);
        let response = crate::adapter::build_web_view(&session);

        // The drop-in DTO carries the shadow fields.
        let dropin = response
            .unit_dropins
            .iter()
            .find(|d| d.unit == "sshd.service")
            .expect("sshd.service drop-in should be in unit_dropins");
        assert_eq!(dropin.shadow_type.as_deref(), Some("full_shadow"));

        // The state change row is present and holds no shadow copy, and
        // the drop-in sends no rationale text: its advisory's sentence is
        // in the catalog.
        let json = serde_json::to_value(&response).expect("serialize");
        let sent = json["unit_dropins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["unit"] == "sshd.service")
            .expect("sshd.service drop-in should be in unit_dropins");
        assert!(sent.get("shadow_rationale").is_none(), "{sent}");
        let sshd = json["unit_states"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["unit"] == "sshd.service")
            .expect("sshd.service should be in unit_states");
        assert!(sshd.get("shadow_type").is_none(), "{sshd}");
    }

    // -- Batch toggle handler slug migration tests ---------------------------

    #[tokio::test]
    async fn batch_toggle_actionable_groups_are_recognized() {
        // Every actionable slug is looked up and its batch built; on an
        // empty snapshot each has no target, so each is the zero-target
        // refusal, never `NotFound`.
        use inspectah_pipeline::section_group::SectionGroup;

        let snap = empty_snapshot();
        let session = RefineSession::new(snap);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });

        let actionable_slugs = SectionGroup::all_in_order()
            .iter()
            .filter(|g| g.has_actionable_sections())
            .map(|g| g.slug())
            .collect::<Vec<_>>();

        let payload = serde_json::json!({ "include": false });
        let body = axum::body::Bytes::from(serde_json::to_vec(&payload).unwrap());

        for slug in actionable_slugs {
            let result = batch_toggle_group(
                State(state.clone()),
                axum::extract::Path(slug.to_string()),
                body.clone(),
            )
            .await;
            assert!(
                matches!(
                    result,
                    Err(AppError(
                        inspectah_refine::types::RefineError::AdvisoryNotToggleable(_)
                    ))
                ),
                "actionable group slug {slug} should be found and have no target"
            );
        }
    }

    #[tokio::test]
    async fn batch_toggle_reference_only_groups_return_error() {
        use inspectah_pipeline::section_group::SectionGroup;

        let snap = empty_snapshot();
        let session = RefineSession::new(snap);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });

        let reference_slugs = SectionGroup::all_in_order()
            .iter()
            .filter(|g| !g.has_actionable_sections())
            .map(|g| g.slug())
            .collect::<Vec<_>>();

        let payload = serde_json::json!({ "include": true });
        let body = axum::body::Bytes::from(serde_json::to_vec(&payload).unwrap());

        for slug in reference_slugs {
            let result = batch_toggle_group(
                State(state.clone()),
                axum::extract::Path(slug.to_string()),
                body.clone(),
            )
            .await;
            assert!(
                result.is_err(),
                "reference-only group slug {slug} should return error"
            );
        }
    }

    #[tokio::test]
    async fn batch_toggle_unknown_slugs_return_error() {
        let snap = empty_snapshot();
        let session = RefineSession::new(snap);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });

        let unknown_slugs = vec!["foobar", "version_changes", "unknown-group"];
        let payload = serde_json::json!({ "include": true });
        let body = axum::body::Bytes::from(serde_json::to_vec(&payload).unwrap());

        for slug in unknown_slugs {
            let result = batch_toggle_group(
                State(state.clone()),
                axum::extract::Path(slug.to_string()),
                body.clone(),
            )
            .await;
            assert!(result.is_err(), "unknown slug {slug} should return error");
        }
    }

    #[test]
    fn section_group_slugs_are_unique() {
        use inspectah_pipeline::section_group::SectionGroup;

        let slugs: Vec<&str> = SectionGroup::all_in_order()
            .iter()
            .map(|g| g.slug())
            .collect();
        let mut deduped = slugs.clone();
        deduped.sort();
        deduped.dedup();
        assert_eq!(slugs.len(), deduped.len(), "all group slugs must be unique");
    }

    #[tokio::test]
    async fn batch_toggle_zero_actionable_items_is_refused() {
        // Empty snapshot → zero items to toggle: refused, as an op on an
        // advisory row is, so nothing claims an exclusion happened.
        let snap = empty_snapshot();
        let session = RefineSession::new(snap);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });

        let payload = serde_json::json!({ "include": false });
        let body = axum::body::Bytes::from(serde_json::to_vec(&payload).unwrap());

        let result = batch_toggle_group(
            State(state),
            axum::extract::Path("packages-group".to_string()),
            body,
        )
        .await;
        assert!(
            matches!(
                result,
                Err(AppError(
                    inspectah_refine::types::RefineError::AdvisoryNotToggleable(_)
                ))
            ),
            "batch toggle with zero actionable items should be refused"
        );
    }

    // -- Group metadata endpoint -------------------------------------------

    #[tokio::test]
    async fn get_groups_returns_all_groups_in_order() {
        use inspectah_pipeline::section_group::SectionGroup;

        let response = get_groups().await;
        let json = response.into_response();
        let body = axum::body::to_bytes(json.into_body(), usize::MAX)
            .await
            .unwrap();
        let groups: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();

        assert_eq!(
            groups.len(),
            SectionGroup::all_in_order().len(),
            "must return all groups"
        );

        // First group is packages
        assert_eq!(groups[0]["slug"], "packages-group");
        assert_eq!(groups[0]["label"], "Packages");
        assert_eq!(groups[0]["has_actionable_sections"], true);

        // Each group has non-empty sections
        for group in &groups {
            let sections = group["sections"].as_array().unwrap();
            assert!(
                !sections.is_empty(),
                "group {} must have sections",
                group["slug"]
            );
            // Each section has id, label and is_triage
            for section in sections {
                assert!(section.get("id").is_some());
                assert!(section.get("label").is_some());
                assert!(section.get("is_triage").is_some());
            }
        }

        // Network group is reference-only
        let network = groups
            .iter()
            .find(|g| g["slug"] == "network-group")
            .unwrap();
        assert_eq!(network["has_actionable_sections"], false);
    }

    // -- Language package pin endpoint tests ----------------------------------

    #[tokio::test]
    async fn set_package_pin_toggles_single_package() {
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};

        let mut snap = empty_snapshot();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/venv".into(),
                name: "app-venv".into(),
                method: inspectah_core::util::METHOD_PYTHON_VENV.into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                lang: "pip".into(),
                packages: vec![
                    LanguagePackage {
                        name: "flask".into(),
                        version: "2.0".into(),
                        pinned: false,
                    },
                    LanguagePackage {
                        name: "requests".into(),
                        version: "2.28".into(),
                        pinned: false,
                    },
                ],
                manifest_files: std::collections::BTreeMap::new(),
                has_c_extensions: false,
                system_site_packages: false,
                ..Default::default()
            }],
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });

        let payload = serde_json::json!({
            "ecosystem": "pip",
            "env_path": "/opt/venv",
            "package": "flask",
            "version": "2.0",
            "pinned": true,
        });
        let body = axum::body::Bytes::from(serde_json::to_vec(&payload).unwrap());

        let result = set_package_pin(State(state.clone()), body).await;
        assert!(result.is_ok(), "set_package_pin should succeed");

        // Verify flask is pinned, requests is not
        let session = state.session.lock().unwrap();
        let snap = session.snapshot_projected();
        let item = snap
            .non_rpm_software
            .as_ref()
            .unwrap()
            .items
            .iter()
            .find(|i| i.path == "/opt/venv")
            .unwrap();
        let flask = item.packages.iter().find(|p| p.name == "flask").unwrap();
        let requests = item.packages.iter().find(|p| p.name == "requests").unwrap();
        assert!(flask.pinned, "flask should be pinned");
        assert!(!requests.pinned, "requests should not be pinned");
    }

    #[tokio::test]
    async fn set_bulk_package_pin_toggles_all_packages_in_env() {
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};

        let mut snap = empty_snapshot();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/usr/lib/node_modules".into(),
                name: "global-npm".into(),
                method: inspectah_core::util::METHOD_NPM_GLOBAL.into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                lang: "npm".into(),
                packages: vec![
                    LanguagePackage {
                        name: "pm2".into(),
                        version: "5.3.0".into(),
                        pinned: false,
                    },
                    LanguagePackage {
                        name: "yarn".into(),
                        version: "1.22.19".into(),
                        pinned: false,
                    },
                ],
                manifest_files: std::collections::BTreeMap::new(),
                has_c_extensions: false,
                system_site_packages: false,
                ..Default::default()
            }],
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });

        let payload = serde_json::json!({
            "ecosystem": "npm",
            "env_path": "/usr/lib/node_modules",
            "pinned": true,
        });
        let body = axum::body::Bytes::from(serde_json::to_vec(&payload).unwrap());

        let result = set_bulk_package_pin(State(state.clone()), body).await;
        assert!(result.is_ok(), "set_bulk_package_pin should succeed");

        // Verify all packages are pinned
        let session = state.session.lock().unwrap();
        let snap = session.snapshot_projected();
        let item = snap
            .non_rpm_software
            .as_ref()
            .unwrap()
            .items
            .iter()
            .find(|i| i.path == "/usr/lib/node_modules")
            .unwrap();
        for pkg in &item.packages {
            assert!(pkg.pinned, "{} should be pinned", pkg.name);
        }
    }

    #[tokio::test]
    async fn set_package_pin_returns_updated_view() {
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};

        let mut snap = empty_snapshot();
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/venv".into(),
                name: "app-venv".into(),
                method: inspectah_core::util::METHOD_PYTHON_VENV.into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                lang: "pip".into(),
                packages: vec![LanguagePackage {
                    name: "django".into(),
                    version: "4.2".into(),
                    pinned: false,
                }],
                manifest_files: std::collections::BTreeMap::new(),
                has_c_extensions: false,
                system_site_packages: false,
                ..Default::default()
            }],
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let state = Arc::new(AppState {
            session: Arc::new(Mutex::new(session)),
        });

        let payload = serde_json::json!({
            "ecosystem": "pip",
            "env_path": "/opt/venv",
            "package": "django",
            "version": "4.2",
            "pinned": true,
        });
        let body = axum::body::Bytes::from(serde_json::to_vec(&payload).unwrap());

        let result = set_package_pin(State(state.clone()), body).await;
        let response = match result {
            Ok(r) => r.into_response(),
            Err(e) => panic!("set_package_pin failed: {}", e.0),
        };
        let resp_body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();

        // Verify the view response includes language_packages with pinned state
        let lang = json["language_packages"].as_array().unwrap();
        assert_eq!(lang.len(), 1);
        assert_eq!(lang[0]["packages"][0]["name"], "django");

        // Also verify directly in the session
        let session = state.session.lock().unwrap();
        let snap = session.snapshot_projected();
        let item = snap
            .non_rpm_software
            .as_ref()
            .unwrap()
            .items
            .first()
            .unwrap();
        let pkg = &item.packages[0];
        eprintln!(
            "Direct check: pkg.name={}, pkg.pinned={}",
            pkg.name, pkg.pinned
        );
        assert_eq!(pkg.name, "django");
        assert!(pkg.pinned, "django should be pinned in projected snapshot");

        eprintln!("JSON check: {:?}", lang[0]["packages"][0]);
        assert_eq!(
            lang[0]["packages"][0]["pinned"], true,
            "django should be pinned in JSON response"
        );
    }
}
