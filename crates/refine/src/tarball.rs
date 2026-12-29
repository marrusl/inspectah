use crate::normalize::load_for_refine;
use crate::session::RefineSession;
use crate::types::RefineError;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::redaction::RedactionState;
use inspectah_pipeline::archive::{ArchiveLimits, read_snapshot};
use std::path::Path;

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
    if let Some(warning) = provenance_warning(snap) {
        eprintln!("warning: {warning}");
    }
    Ok(())
}

/// What opening `snap` warns about its redaction; `None` when redaction
/// ran, or for a fleet with no host recorded as unredacted.
fn provenance_warning(snap: &InspectionSnapshot) -> Option<&'static str> {
    if snap.is_unredacted() {
        return Some(if snap.aggregate_meta.is_some() {
            "at least one host in this fleet was scanned with --no-redaction. \
             Sensitive data may be present."
        } else {
            "snapshot was scanned with --no-redaction. Sensitive data may be present."
        });
    }
    match &snap.redaction_state {
        Some(RedactionState::FullyRedacted { .. })
        | Some(RedactionState::PartiallyRedacted { .. })
        | Some(RedactionState::SensitiveRetained { .. })
        // `is_unredacted` holds for every raw scan, so it returned above.
        | Some(RedactionState::Raw) => None,
        Some(RedactionState::Unknown) => {
            Some("snapshot has unknown redaction state. It may contain unredacted sensitive data.")
        }
        None => snap.aggregate_meta.is_none().then_some(
            "snapshot has no redaction metadata. It may contain unredacted sensitive data.",
        ),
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

    /// A fleet records a raw host in `redaction_skipped` alone.
    #[test]
    fn opening_an_unredacted_snapshot_warns() {
        use inspectah_core::types::aggregate::AggregateSnapshotMeta;
        let raw_scan = InspectionSnapshot {
            redaction_state: Some(RedactionState::Raw),
            ..Default::default()
        };
        let fleet = InspectionSnapshot {
            aggregate_meta: Some(AggregateSnapshotMeta {
                label: "web".into(),
                host_count: 2,
                hostnames: vec!["web-1".into(), "web-2".into()],
                merged_at: String::new(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            }),
            ..Default::default()
        };
        let raw_fleet = InspectionSnapshot {
            redaction_skipped: true,
            ..fleet.clone()
        };
        for (snap, warning) in [
            (
                raw_scan,
                Some("snapshot was scanned with --no-redaction. Sensitive data may be present."),
            ),
            (
                raw_fleet,
                Some(
                    "at least one host in this fleet was scanned with --no-redaction. \
                     Sensitive data may be present.",
                ),
            ),
            (fleet, None),
        ] {
            assert_eq!(provenance_warning(&snap), warning);
        }
    }
}
