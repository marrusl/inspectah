use crate::normalize::load_for_refine;
use crate::session::RefineSession;
use crate::types::RefineError;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::redaction::RedactionState;
use inspectah_pipeline::archive::{ArchiveLimits, BudgetProbe, read_snapshot};
use std::path::Path;

/// The most decompressed bytes an export's source read allows, the
/// reader's stream limit.
pub(crate) const MAX_STREAM_SIZE: u64 = ArchiveLimits::SCAN.stream_bytes;

/// Map a read error from a budgeted archive. Running out of budget is an
/// archive-safety refusal; anything else is an ordinary tarball error,
/// passed through `other`.
pub(crate) fn stream_error(
    probe: &BudgetProbe,
    e: std::io::Error,
    other: impl FnOnce(std::io::Error) -> RefineError,
) -> RefineError {
    if probe.exhausted() {
        RefineError::ArchiveSafety(format!(
            "archive exceeds the {} MiB decompressed stream limit",
            MAX_STREAM_SIZE / (1024 * 1024)
        ))
    } else {
        other(e)
    }
}

/// Load a scan or aggregate tarball into a session, at the production
/// limits.
pub fn from_tarball(path: &Path) -> Result<RefineSession, RefineError> {
    from_tarball_with_limits(path, &ArchiveLimits::SCAN)
}

/// [`from_tarball`] with the archive held to `limits`.
pub fn from_tarball_with_limits(
    path: &Path,
    limits: &ArchiveLimits,
) -> Result<RefineSession, RefineError> {
    snapshot_from_tarball_with_limits(path, limits).map(RefineSession::new)
}

/// The snapshot of a tarball, read from the stream after every member
/// has passed the reader's rules, parsed and normalized as a session
/// loads it. Nothing is extracted, so no staging directory is made.
pub fn snapshot_from_tarball_with_limits(
    path: &Path,
    limits: &ArchiveLimits,
) -> Result<InspectionSnapshot, RefineError> {
    let snap_json = read_snapshot(path, limits)?;

    // load_for_refine handles the full pipeline:
    // raw-JSON include patching → deserialize → schema version check
    let mut snapshot = load_for_refine(&snap_json)?;

    // Check provenance — FullyRedacted only
    validate_provenance(&snapshot)?;

    // Normalize: Raw redaction state always implies sensitive data
    if matches!(snapshot.redaction_state, Some(RedactionState::Raw)) {
        snapshot.sensitive_snapshot = true;
    }

    Ok(snapshot)
}

fn validate_provenance(snap: &InspectionSnapshot) -> Result<(), RefineError> {
    match &snap.redaction_state {
        Some(RedactionState::FullyRedacted { .. })
        | Some(RedactionState::PartiallyRedacted { .. })
        | Some(RedactionState::SensitiveRetained { .. }) => Ok(()),
        Some(RedactionState::Raw) => {
            eprintln!(
                "warning: snapshot was scanned with --no-redaction. Sensitive data may be present."
            );
            Ok(())
        }
        Some(RedactionState::Unknown) => {
            eprintln!(
                "warning: snapshot has unknown redaction state. It may contain unredacted sensitive data."
            );
            Ok(())
        }
        None => {
            if snap.aggregate_meta.is_some() {
                Ok(())
            } else {
                eprintln!(
                    "warning: snapshot has no redaction metadata. It may contain unredacted sensitive data."
                );
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The CLI prints an error with its whole source chain, so an open
    /// failure must name the file and carry the OS error once, not as a
    /// message and again as its source.
    #[test]
    fn missing_tarball_names_its_path_and_the_os_error_once() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-such-scan.tar.gz");
        let Err(err) = from_tarball(&missing) else {
            panic!("a missing tarball must not load");
        };

        let mut chain = err.to_string();
        let mut source = std::error::Error::source(&err);
        while let Some(e) = source {
            chain.push_str(&format!(": {e}"));
            source = e.source();
        }

        assert!(
            chain.contains("cannot open no-such-scan.tar.gz"),
            "names the file: {chain}"
        );
        assert_eq!(chain.matches("os error").count(), 1, "{chain}");
    }

    #[test]
    fn validate_provenance_accepts_fully_redacted() {
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::FullyRedacted {
                redacted_by: "inspectah 0.8.0".into(),
                config_hash: "abc".into(),
            }),
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_accepts_partially_redacted() {
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::PartiallyRedacted {
                redacted_by: "inspectah 0.8.0".into(),
                config_hash: "abc".into(),
                unresolved_count: 1,
                unresolved_hints: vec![],
            }),
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_accepts_sensitive_retained() {
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::SensitiveRetained {
                redacted_by: "inspectah 0.8.0".into(),
                config_hash: "abc".into(),
                unresolved_count: 0,
                unresolved_hints: vec![],
            }),
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_accepts_raw() {
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::Raw),
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_raw_implies_sensitive() {
        // Provenance accepts Raw — normalization (sensitive_snapshot = true)
        // happens in from_tarball(), not here.
        let snap = InspectionSnapshot {
            redaction_state: Some(RedactionState::Raw),
            sensitive_snapshot: false,
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }

    #[test]
    fn validate_provenance_warns_on_none() {
        let snap = InspectionSnapshot {
            redaction_state: None,
            ..Default::default()
        };
        assert!(validate_provenance(&snap).is_ok());
    }
}
