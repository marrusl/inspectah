use axum::http::StatusCode;
use axum::response::{IntoResponse, Json};
use inspectah_refine::types::RefineError;
use serde_json::json;

pub struct AppError(pub RefineError);

/// The refusal key of an op on a locked row (spec § 9.1).
pub const ROW_LOCKED: &str = "row_locked";
/// The refusal key of an export whose locks contradict the lock rules.
pub const LOCKS_CONTRADICTED: &str = "locks_contradicted";
/// The refusal key of an op that needed the `warn` acknowledgement.
pub const WARN_UNACKNOWLEDGED: &str = "warn_unacknowledged";
/// The refusal key of a repo or group switch that would leave only
/// `warn` rows, which it lists in `item_ids`.
pub const WARN_ROWS_LEFT_UNCHANGED: &str = "warn_rows_left_unchanged";
/// The refusal key of a batch the server did not build.
pub const BATCH_NOT_ACCEPTED: &str = "batch_not_accepted";
/// The refusal key of a batch toggle asking to include.
pub const BULK_INCLUDE_NOT_ACCEPTED: &str = "bulk_include_not_accepted";
/// The refusal key of local user delivery set to Image on a snapshot
/// with no baseline.
pub const IMAGE_DELIVERY_NEEDS_BASELINE: &str = "image_delivery_needs_baseline";
/// The refusal keys of an op a kernel argument row cannot take, one per
/// `inspectah_refine::types::KernelArgumentRefusal` case.
pub const KERNEL_ARGUMENT_CONTROL_CHARACTER: &str = "kernel_argument_control_character";
pub const KERNEL_ARGUMENT_UNCLOSED_QUOTE: &str = "kernel_argument_unclosed_quote";
pub const KERNEL_ARGUMENT_NAMES_DIFFER: &str = "kernel_argument_names_differ";
pub const KERNEL_ARGUMENT_REDACTION_PLACEHOLDER: &str = "kernel_argument_redaction_placeholder";
pub const KERNEL_ARGUMENT_NOT_WRITTEN_AS_TYPED: &str = "kernel_argument_not_written_as_typed";
pub const KERNEL_ARGUMENT_VALUE_UNWRITABLE: &str = "kernel_argument_value_unwritable";
pub const KERNEL_ARGUMENT_DISCARD_UNWRITABLE: &str = "kernel_argument_discard_unwritable";
/// Every refusal whose body is a key and typed fields. Each key has a
/// catalog entry, which the UI renders as the refusal's text.
pub const REFUSAL_KEYS: &[&str] = &[
    ROW_LOCKED,
    LOCKS_CONTRADICTED,
    WARN_UNACKNOWLEDGED,
    WARN_ROWS_LEFT_UNCHANGED,
    BATCH_NOT_ACCEPTED,
    BULK_INCLUDE_NOT_ACCEPTED,
    IMAGE_DELIVERY_NEEDS_BASELINE,
    KERNEL_ARGUMENT_CONTROL_CHARACTER,
    KERNEL_ARGUMENT_UNCLOSED_QUOTE,
    KERNEL_ARGUMENT_NAMES_DIFFER,
    KERNEL_ARGUMENT_REDACTION_PLACEHOLDER,
    KERNEL_ARGUMENT_NOT_WRITTEN_AS_TYPED,
    KERNEL_ARGUMENT_VALUE_UNWRITABLE,
    KERNEL_ARGUMENT_DISCARD_UNWRITABLE,
];

/// The server-log line for an error. Its text can carry snapshot paths
/// and the upload directory, which derives from the tarball's filename,
/// so control characters are escaped: a newline would forge a log line
/// and an ESC would reach the operator's terminal.
fn log_line(err: &RefineError) -> String {
    format!("refine: {}", err.to_string().escape_debug())
}

impl IntoResponse for AppError {
    fn into_response(self) -> axum::response::Response {
        // Refusals whose body is a key and typed fields, not a message.
        match &self.0 {
            // An op on a locked row, which offers no decision (spec § 9.1).
            RefineError::RowLocked(item_id) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({ "error": ROW_LOCKED, "item_id": item_id })),
                )
                    .into_response();
            }
            // An op that would start a `warn` row shipping, or change what
            // an included one ships, without the acknowledgement (spec
            // § 9.1, decision 33).
            RefineError::WarnUnacknowledged(item_id) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({ "error": WARN_UNACKNOWLEDGED, "item_id": item_id })),
                )
                    .into_response();
            }
            // A switch that would leave only `warn` rows: refused with
            // them, so the client can name each (spec § 9.1).
            RefineError::WarnRowsLeftUnchanged(item_ids) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({ "error": WARN_ROWS_LEFT_UNCHANGED, "item_ids": item_ids })),
                )
                    .into_response();
            }
            // An op a kernel argument row cannot take: the refusal's key
            // and typed fields, with the row it named (kernel argument rows
            // spec § 6.4).
            RefineError::KernelArgumentRefused { item_id, refusal } => {
                let mut body = serde_json::to_value(refusal)
                    .expect("a refusal is a tag and string fields, which always serialize");
                body["item_id"] = json!(item_id);
                return (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response();
            }
            // Requests the endpoint does not support (spec § 9.1, decision
            // 46): a batch only the server builds, and a bulk include.
            RefineError::BatchNotAccepted => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": BATCH_NOT_ACCEPTED })),
                )
                    .into_response();
            }
            RefineError::BulkIncludeNotAccepted => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": BULK_INCLUDE_NOT_ACCEPTED })),
                )
                    .into_response();
            }
            // Image delivery with no baseline to tell which groups the
            // base has: a well-formed request the session refuses.
            RefineError::ImageDeliveryNeedsBaseline => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({ "error": IMAGE_DELIVERY_NEEDS_BASELINE })),
                )
                    .into_response();
            }
            // The session's locks contradict the lock rules, found before
            // an export is written: a well-formed request the session
            // refuses. Not 409, which the client reads as a stale
            // generation and answers by re-fetching the view.
            RefineError::LocksContradicted(violation) => {
                eprintln!("{}", log_line(&self.0));
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({ "error": LOCKS_CONTRADICTED, "violation": violation })),
                )
                    .into_response();
            }
            _ => {}
        }
        let (status, message) = match &self.0 {
            RefineError::UnknownTarget(t) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("unknown target: {t}"),
            ),
            RefineError::NothingToUndo => (StatusCode::CONFLICT, "nothing to undo".into()),
            RefineError::NothingToRedo => (StatusCode::CONFLICT, "nothing to redo".into()),
            RefineError::StaleGeneration { expected, actual } => (
                StatusCode::CONFLICT,
                format!("stale generation: expected {expected}, got {actual}"),
            ),
            RefineError::UntrustedSnapshot(msg) => (StatusCode::UNPROCESSABLE_ENTITY, msg.clone()),
            RefineError::ArchiveSafety(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            RefineError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            RefineError::NotFound(msg) => (StatusCode::NOT_FOUND, msg.clone()),
            // Advisory and Inventory findings are display-only. A toggle on
            // one is a well-formed request the session is right to refuse,
            // not a server fault — and the client needs the reason to say
            // anything useful about it.
            RefineError::AdvisoryNotToggleable(t) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("advisory finding is not toggleable: {t}"),
            ),
            RefineError::InventoryNotToggleable(t) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("inventory finding is not toggleable: {t}"),
            ),
            // A group (and, by the same § 3.7 rule, a repo) op whose
            // effective members already hold the requested state, or whose
            // effective set is empty, is refused rather than silently
            // accepted with 200 and no recorded change (item 1.9).
            RefineError::NoopTarget(t) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("nothing to change: {t}"),
            ),
            // A withheld machine-state file, or an edit holding a
            // credential: the export has nothing it could carry, so the op
            // is refused and nothing is recorded.
            RefineError::NotCarriable(t) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("not carried: {t}"),
            ),
            // A snapshot whose recorded staged file fails confinement is a
            // conflict with the session's state, not a server fault: the
            // DELETE itself is well-formed, and the upload route already
            // answers the same tampered `cache_path` with 409. The public
            // message names at most the basename the operator chose; the
            // detail, which names the upload directory, goes to the log.
            RefineError::StagedFileRefused(refusal) => {
                eprintln!("{}", log_line(&self.0));
                (StatusCode::CONFLICT, refusal.public_message())
            }
            // Internal errors — do not leak details
            _ => (StatusCode::INTERNAL_SERVER_ERROR, "internal error".into()),
        };

        (status, Json(json!({ "error": message }))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use inspectah_core::rpm_filename::StagedName;
    use inspectah_refine::types::{StagedFileRefusal, StagedFileRefusalReason};

    async fn respond(err: RefineError) -> (StatusCode, String) {
        let response = AppError(err).into_response();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    /// A withheld machine-state file, or an edit holding a credential, is
    /// a well-formed request the session refuses: 422, `not carried:`.
    #[tokio::test]
    async fn a_not_carriable_op_is_422_not_carried() {
        let (status, body) = respond(RefineError::NotCarriable(
            "/etc/krb5.keytab is withheld".into(),
        ))
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body,
            r#"{"error":"not carried: /etc/krb5.keytab is withheld"}"#
        );
    }

    /// Every key-only refusal has a catalog entry, so the UI renders it as
    /// a sentence and never shows the key.
    #[test]
    fn refusal_keys_are_catalog_keys() {
        for key in REFUSAL_KEYS {
            assert!(
                inspectah_core::catalog::label(key).is_some(),
                "{key} has no catalog entry"
            );
        }
    }

    /// A lock refusal is a key and typed fields: the row an op named, or
    /// the contradiction an export found.
    #[tokio::test]
    async fn lock_refusals_are_keys_and_typed_fields() {
        use inspectah_pipeline::defaults::{LockViolation, LockedRow};
        use inspectah_refine::types::ItemId;
        let (status, body) = respond(RefineError::RowLocked(ItemId::Config {
            path: "/etc/a.conf".into(),
        }))
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body,
            r#"{"error":"row_locked","item_id":{"key":{"path":"/etc/a.conf"},"kind":"Config"}}"#
        );
        let (status, body) = respond(RefineError::LocksContradicted(LockViolation::NotLocked {
            item: LockedRow::Unit {
                unit: "packagekit.service".into(),
            },
        }))
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body,
            r#"{"error":"locks_contradicted","violation":{"item":{"kind":"unit","unit":"packagekit.service"},"kind":"not_locked"}}"#
        );
    }

    /// The acknowledgement's refusals are keys and typed fields: no
    /// display text crosses the wire (spec § 9.1).
    #[tokio::test]
    async fn acknowledgement_refusals_are_keys_and_typed_fields() {
        use inspectah_refine::types::ItemId;
        let pkg = || ItemId::Package {
            name: "mytool".into(),
            arch: "x86_64".into(),
        };
        let cases = [
            (
                RefineError::WarnUnacknowledged(pkg()),
                StatusCode::UNPROCESSABLE_ENTITY,
                r#"{"error":"warn_unacknowledged","item_id":{"key":{"arch":"x86_64","name":"mytool"},"kind":"Package"}}"#,
            ),
            (
                RefineError::WarnRowsLeftUnchanged(vec![pkg()]),
                StatusCode::UNPROCESSABLE_ENTITY,
                r#"{"error":"warn_rows_left_unchanged","item_ids":[{"key":{"arch":"x86_64","name":"mytool"},"kind":"Package"}]}"#,
            ),
            (
                RefineError::BatchNotAccepted,
                StatusCode::BAD_REQUEST,
                r#"{"error":"batch_not_accepted"}"#,
            ),
            (
                RefineError::BulkIncludeNotAccepted,
                StatusCode::BAD_REQUEST,
                r#"{"error":"bulk_include_not_accepted"}"#,
            ),
            (
                RefineError::ImageDeliveryNeedsBaseline,
                StatusCode::UNPROCESSABLE_ENTITY,
                r#"{"error":"image_delivery_needs_baseline"}"#,
            ),
        ];
        for (err, want_status, want_body) in cases {
            let (status, body) = respond(err).await;
            assert_eq!(status, want_status, "{want_body}");
            assert_eq!(body, want_body);
        }
    }

    /// A kernel argument refusal is a key, the row's `item_id` and the
    /// case's typed fields, all 422 (kernel argument rows spec § 6.4).
    #[tokio::test]
    async fn kernel_argument_refusals_are_keys_and_typed_fields() {
        use inspectah_refine::types::{ItemId, KernelArgumentRefusal};
        let id = r#""item_id":{"key":{"name":"opt"},"kind":"KernelArgument"}"#;
        let cases = [
            (
                KernelArgumentRefusal::ControlCharacter,
                format!(r#"{{"error":"kernel_argument_control_character",{id}}}"#),
            ),
            (
                KernelArgumentRefusal::UnclosedQuote,
                format!(r#"{{"error":"kernel_argument_unclosed_quote",{id}}}"#),
            ),
            (
                KernelArgumentRefusal::NamesDiffer { name: "opt".into() },
                format!(r#"{{"error":"kernel_argument_names_differ",{id},"name":"opt"}}"#),
            ),
            (
                KernelArgumentRefusal::RedactionPlaceholder,
                format!(r#"{{"error":"kernel_argument_redaction_placeholder",{id}}}"#),
            ),
            (
                KernelArgumentRefusal::NotWrittenAsTyped,
                format!(r#"{{"error":"kernel_argument_not_written_as_typed",{id}}}"#),
            ),
            (
                KernelArgumentRefusal::ValueUnwritable,
                format!(r#"{{"error":"kernel_argument_value_unwritable",{id}}}"#),
            ),
            (
                KernelArgumentRefusal::DiscardUnwritable {
                    name: "opt".into(),
                    value: r#"opt=a"b"#.into(),
                },
                format!(
                    r#"{{"error":"kernel_argument_discard_unwritable",{id},"name":"opt","value":"opt=a\"b"}}"#
                ),
            ),
        ];
        for (refusal, want_body) in cases {
            assert!(REFUSAL_KEYS.contains(&refusal.key()), "{want_body}");
            let (status, body) = respond(RefineError::KernelArgumentRefused {
                item_id: ItemId::KernelArgument { name: "opt".into() },
                refusal: Box::new(refusal),
            })
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{want_body}");
            assert_eq!(body, want_body);
        }
    }

    #[tokio::test]
    async fn unlisted_variants_stay_a_flat_500() {
        let detail = "remove staged file /var/lib/secret/uploads/x.rpm: denied";
        for err in [
            RefineError::TarballError(detail.into()),
            RefineError::RenderFailed(detail.into()),
            RefineError::SnapshotLoad(detail.into()),
        ] {
            let (status, body) = respond(err).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(body, r#"{"error":"internal error"}"#);
        }
    }

    #[tokio::test]
    async fn a_staged_file_refusal_is_409_and_never_names_a_directory() {
        let dir = "/var/lib/secret/uploads";
        let cases = [
            (
                StagedFileRefusalReason::OutsideUploadDir,
                Some("epel-release-9-12.el9.noarch.rpm"),
                r#"{"error":"refusing to remove epel-release-9-12.el9.noarch.rpm: the snapshot records it outside this session's upload directory"}"#,
            ),
            (
                StagedFileRefusalReason::NotRegularFile,
                Some("a.rpm"),
                r#"{"error":"refusing to remove a.rpm: it is not a regular file"}"#,
            ),
            (
                StagedFileRefusalReason::InvalidName,
                None,
                r#"{"error":"refusing to remove a staged file: the snapshot records a name that is not a valid staged filename"}"#,
            ),
        ];
        for (reason, name, expected) in cases {
            let basename = name.map(|n| StagedName::parse(n).unwrap());
            let err = RefineError::StagedFileRefused(StagedFileRefusal::new(
                reason,
                basename,
                format!("something in {dir}"),
            ));
            let (status, body) = respond(err).await;
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(body, expected);
            assert!(!body.contains('/'), "no path separator: {body}");
        }
    }

    /// The log detail names paths from the snapshot and the upload
    /// directory, which derives from the tarball's filename. A newline
    /// there would forge a second log line, and an ESC would drive the
    /// operator's terminal.
    #[test]
    fn the_refusal_log_line_escapes_control_characters() {
        let err = RefineError::StagedFileRefused(StagedFileRefusal::new(
            StagedFileRefusalReason::OutsideUploadDir,
            None,
            "/tmp/scan\nrefine: forged\u{1b}[2J.rpm".into(),
        ));
        let line = log_line(&err);
        assert!(!line.chars().any(char::is_control), "raw control: {line:?}");
        assert!(line.contains(r"scan\nrefine: forged"), "{line}");
        assert!(line.contains(r"\u{1b}[2J"), "{line}");
        assert!(
            line.starts_with("refine: refusing to remove a staged file: "),
            "{line}"
        );
    }

    #[test]
    fn a_basename_with_a_separator_or_control_byte_cannot_be_named() {
        // The public message names only a `StagedName`, so these can never
        // reach a response.
        for name in ["../x.rpm", "a/b.rpm", "a\nb.rpm", "a\u{7}b.rpm", "a\rb.rpm"] {
            assert!(StagedName::parse(name).is_err(), "{name:?}");
        }
    }
}
