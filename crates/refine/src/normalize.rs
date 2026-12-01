//! Loading a snapshot for refine. Refine decides no default: the scan's
//! and the aggregate command's default passes write every one, and a load
//! only refuses a snapshot whose locks contradict the lock rules.

use crate::types::RefineError;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_pipeline::defaults::check_locks;

/// Load a raw JSON snapshot for refine.
///
/// Loads through `InspectionSnapshot::load()`, so the schema version gate,
/// machine-state validation and the repo ownership check are the same as
/// every other loader's. A row whose `disposition` is absent takes its
/// field's named serde default, as on every other load path.
///
/// Every default is the scan's or the aggregate command's, and refine
/// writes none (spec § 4.2, § 9.1 "Load"): a snapshot opens as it was
/// written. Then the lock check: a snapshot whose locks contradict the
/// lock rules is refused, never repaired.
pub fn load_for_refine(raw_json: &str) -> Result<InspectionSnapshot, RefineError> {
    let snap =
        InspectionSnapshot::load(raw_json).map_err(|e| RefineError::SnapshotLoad(e.to_string()))?;
    check_locks(&snap).map_err(RefineError::LocksContradicted)?;

    Ok(snap)
}
