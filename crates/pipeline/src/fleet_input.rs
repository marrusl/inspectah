//! An aggregate input's snapshot, read through the shared archive reader.
//!
//! `inspectah aggregate` reads each input tarball's snapshot here, so an
//! input passes the same rules and limits as every other reader of an
//! inspectah tarball ([`crate::archive::read_archive`]): one
//! `inspection-snapshot.json`, directly below the one top directory.

use std::path::Path;

use inspectah_core::snapshot::{InspectionSnapshot, SnapshotError};
use inspectah_core::types::redaction::RedactionState;

use crate::archive::{ArchiveError, ArchiveLimits, read_snapshot};

/// Why an input's snapshot could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum FleetInputError {
    /// The tarball cannot be read, or the reader refused it.
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    /// The snapshot does not parse, or its schema is refused.
    #[error("failed to parse snapshot: {0}")]
    Parse(String),
    /// The snapshot parses but was not compared with a base of the
    /// host's own major release, so no fleet can be built on it.
    #[error("{0}")]
    Refused(inspectah_core::snapshot::SnapshotRefusal),
}

/// The snapshot in the tarball at `path`, held to `limits`.
///
/// A snapshot that records raw redaction is marked sensitive, whatever it
/// says: unredacted secrets always are.
pub fn load_snapshot(
    path: &Path,
    limits: &ArchiveLimits,
) -> Result<InspectionSnapshot, FleetInputError> {
    let json = read_snapshot(path, limits)?;
    let mut snapshot = InspectionSnapshot::load(&json).map_err(|e| match e {
        SnapshotError::Release(refusal) => FleetInputError::Refused(refusal),
        other => FleetInputError::Parse(other.to_string()),
    })?;
    if matches!(snapshot.redaction_state, Some(RedactionState::Raw)) {
        snapshot.sensitive_snapshot = true;
    }
    Ok(snapshot)
}
