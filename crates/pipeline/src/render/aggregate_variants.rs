//! `aggregate/variants/`: the content of every alternative variant of a
//! fleet's config files, drop-ins, quadlets and compose files, one file
//! per variant.
//!
//! The selected variant of a path is materialized where it ships (`config/`,
//! `drop-ins/`, `quadlet/`, `compose/`); the alternatives are kept here so a fleet's
//! output holds every variant's content. The aggregate command and refine's
//! export both write it, so the aggregate tarball equals an untouched
//! refine export of it (spec § 12.2).

use std::path::{Path, PathBuf};

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::aggregate::VariantSelection;
use sha2::{Digest, Sha256};

use crate::build::extract::{confined_rel, create_confined_dir};

/// Where a fleet's alternative variants are written, under the output root.
pub const AGGREGATE_VARIANTS_DIR: &str = "aggregate/variants";

/// Hex digits of the content digest that name a variant's file.
const SHORT_HASH_LEN: usize = 12;

/// Write `aggregate/variants/<path>/<hash>.content` for every alternative
/// config entry, drop-in, quadlet unit and compose file of `snap`. A snapshot that is not
/// a fleet has no alternative, and nothing is written.
///
/// Each path is an absolute host path from the snapshot, so it is confined
/// to `out` first: a path that would leave it fails with
/// `ErrorKind::InvalidData`, naming the path with its control characters
/// replaced.
pub fn write_aggregate_variants(snap: &InspectionSnapshot, out: &Path) -> std::io::Result<()> {
    let variant_dir = |path: &str| -> std::io::Result<PathBuf> {
        let untrusted = |v: crate::build::extract::ArchiveViolation| {
            let shown: String = v
                .to_string()
                .chars()
                .map(|c| if c.is_control() { '?' } else { c })
                .collect();
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("aggregate variant path: {shown}"),
            )
        };
        // One `strip_prefix('/')` leaves `..` in place and leaves a `//`
        // path absolute, which `Path::join` lets replace `out`.
        let rel = confined_rel(path.strip_prefix('/').unwrap_or(path)).map_err(untrusted)?;
        let root = confined_rel(AGGREGATE_VARIANTS_DIR).map_err(untrusted)?;
        let root = create_confined_dir(out, root)?;
        create_confined_dir(&root, rel)
    };
    let write = |path: &str, content: &str| -> std::io::Result<()> {
        let hash = format!("{:x}", Sha256::digest(content.as_bytes()));
        let dir = variant_dir(path)?;
        std::fs::write(
            dir.join(format!("{}.content", &hash[..SHORT_HASH_LEN])),
            content,
        )
    };

    // A host whose copy could not be read has no content to preserve: an
    // empty `.content` file here would claim one.
    if let Some(cfg) = snap.config.as_ref() {
        for entry in &cfg.files {
            if entry.variant_selection == VariantSelection::Alternative && entry.content_captured()
            {
                write(&entry.path, &entry.content)?;
            }
        }
    }
    if let Some(units) = snap.units.as_ref() {
        for dropin in &units.drop_ins {
            if dropin.variant_selection == VariantSelection::Alternative {
                write(&dropin.path, &dropin.content)?;
            }
        }
    }
    if let Some(containers) = snap.containers.as_ref() {
        for quadlet in &containers.quadlet_units {
            if quadlet.variant_selection == VariantSelection::Alternative {
                write(&quadlet.path, &quadlet.content)?;
            }
        }
        // A compose file ships its captured content
        // ([`super::compose::compose_content`]); one with none has
        // nothing to preserve.
        for compose in &containers.compose_files {
            if compose.variant_selection == VariantSelection::Alternative
                && let Some(content) = super::compose::compose_content(snap, compose)
            {
                write(&compose.path, &content)?;
            }
        }
    }
    Ok(())
}
