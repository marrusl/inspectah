//! Advisory findings shared across the `render_all` artifacts, and the
//! catalog text the reports show for advisories and reasons.
//!
//! A report advisory is a finding the user cannot act on through
//! include/exclude: it carries a rationale and nothing else. The `/var`
//! advisory reaches the renderers through a dedicated snapshot field, but
//! the config inspector folds its advisories into
//! `ConfigFileEntry.disposition`, where every include-filtered table drops
//! them alongside the entries the user excluded on purpose. This module
//! lifts them back out so each renderer presents them as advisories rather
//! than losing them.
//!
//! Every label and reason sentence a report prints comes from the catalog
//! ([`catalog_label`], [`reason_sentence`]); a wire key is never display
//! text.

use inspectah_core::catalog;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::finding::ShadowType;
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};
use serde::Serialize;
use serde_json::Value;

use super::configtree::{StagedFileKind, StagedWrites};

/// A config-borne advisory finding, borrowed from the snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigAdvisory<'a> {
    /// Path of the config file the advisory is about.
    pub path: &'a str,
    /// Why this finding is advisory rather than actionable.
    pub advisory_type: &'a AdvisoryType,
    /// Human-readable explanation carried on the disposition.
    pub rationale: &'a str,
}

/// Collect every config entry whose disposition is informational with an advisory.
///
/// Today that is the cross-tree symlink detector and the modernization
/// pattern catalog, both in the config inspector. The walk is variant-driven
/// rather than type-driven so a new `AdvisoryType` reaches the renderers
/// without a change here.
pub fn config_advisories(snap: &InspectionSnapshot) -> Vec<ConfigAdvisory<'_>> {
    let Some(config) = snap.config.as_ref() else {
        return Vec::new();
    };

    config
        .files
        .iter()
        .filter_map(|f| match &f.disposition {
            Disposition::Informational {
                advisory:
                    Some(ReportAdvisory {
                        advisory_type,
                        rationale,
                    }),
            } => Some(ConfigAdvisory {
                path: &f.path,
                advisory_type,
                rationale,
            }),
            _ => None,
        })
        .collect()
}

/// The escape a surface gives the catalog for each value a sentence
/// substitutes ([`catalog::sentence_with`]): the HTML report passes
/// [`no_escape`], since its template engine escapes, and the Markdown
/// audit a code-span helper.
pub type Escape<'e> = &'e dyn Fn(&str) -> String;

/// The [`Escape`] of a surface that escapes the whole text itself.
pub fn no_escape(value: &str) -> String {
    value.to_string()
}

/// Whether the image gets the file a unit file advisory is about, by the
/// export's staged writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileCarriage {
    /// The export writes the file from this row.
    Carried,
    /// The operator, or a default, excluded the row.
    Excluded,
    /// The row is included, and the export still does not write it: the
    /// stager withheld it (a conflict, a zero-length unit file) or refused
    /// its path. The Containerfile's FIXME line says why.
    Withheld,
}

/// One advisory as a report lists it: its catalog label, what it is
/// about, and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedAdvisory {
    /// The catalog label, the heading the advisory is listed under.
    pub label: String,
    /// The unit name or file path the advisory is about.
    pub subject: String,
    /// A report advisory's stored rationale, or a carry advisory's
    /// catalog sentence with its values escaped for the surface.
    pub text: String,
    /// For an advisory on a unit file row (a full shadow), whether the
    /// image gets the file; `None` for an advisory on a state change.
    pub file: Option<FileCarriage>,
}

/// Every advisory of the units section, stored or computed (§ 10 of the
/// aggregate contract convergence spec), in this order: each state
/// change's stored report advisory, then each state change's carry
/// advisories ([`unit_row_advisories`](super::unit_plan::unit_row_advisories)),
/// then the `full_shadow` advisory of each full-shadow unit file, which is
/// a file row and never a state change. `escape` is the surface's, for
/// the values a carry advisory's sentence substitutes.
pub fn unit_advisories(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
    escape: Escape<'_>,
) -> Vec<ListedAdvisory> {
    let Some(units) = snap.units.as_ref() else {
        return Vec::new();
    };
    let stored = units.state_changes.iter().filter_map(|s| {
        s.disposition.advisory().map(|advisory| ListedAdvisory {
            label: catalog_label(&advisory.advisory_type),
            subject: s.unit().name().as_str().to_string(),
            text: advisory.rationale.clone(),
            file: None,
        })
    });
    let staged = super::configtree::staged_writes(snap);
    let plan = super::unit_plan::plan_units(snap, &staged, uploads);
    let computed = units.state_changes.iter().flat_map(|s| {
        let name = s.unit().name().as_str();
        super::unit_plan::unit_row_advisories(snap, &plan, name)
            .into_iter()
            .map(move |advisory| ListedAdvisory {
                label: catalog_label(&advisory),
                subject: name.to_string(),
                text: catalog::sentence_with(&advisory, escape),
                file: None,
            })
    });
    let shadows = units
        .drop_ins
        .iter()
        .filter(|d| d.shadow_type == Some(ShadowType::FullShadow))
        .map(|d| ListedAdvisory {
            label: catalog_label(&CarryAdvisory::FullShadow),
            subject: d.path.clone(),
            text: catalog::sentence_with(&CarryAdvisory::FullShadow, escape),
            file: Some(drop_in_carriage(&staged, &d.path, &d.disposition)),
        });
    stored.chain(computed).chain(shadows).collect()
}

/// Whether the image gets the drop-in row at `path`: excluded by its
/// disposition, or included and then written by the export from a
/// drop-in, or included and not written.
fn drop_in_carriage(
    staged: &StagedWrites<'_>,
    path: &str,
    disposition: &Disposition,
) -> FileCarriage {
    if !disposition.is_included() {
        return FileCarriage::Excluded;
    }
    let written = Destination::new(path)
        .ok()
        .and_then(|dest| staged.writes.get(&dest))
        .is_some_and(|write| write.source == StagedFileKind::DropIn);
    if written {
        FileCarriage::Carried
    } else {
        FileCarriage::Withheld
    }
}

/// The wire key of an advisory or reason: a unit variant's serialized
/// name (a `ReportAdvisoryType`), or the `key` or `kind` tag of a tagged
/// one (a `CarryAdvisory`, a `DefaultReason`, a `LockReason`).
fn wire_key<T: Serialize>(message: &T) -> String {
    match serde_json::to_value(message) {
        Ok(Value::String(key)) => key,
        Ok(Value::Object(fields)) => ["key", "kind"]
            .into_iter()
            .find_map(|tag| fields.get(tag).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

/// The catalog label of a report advisory type or a carry advisory, the
/// heading a report shows it under.
///
/// The renderers cannot meet a key the catalog lacks: the keys are enum
/// variants and the catalog tests cover every one. Should one get through,
/// the wire key is returned, as [`catalog::sentence`] does, so nothing is
/// silently dropped.
pub fn catalog_label<T: Serialize>(advisory: &T) -> String {
    let key = wire_key(advisory);
    catalog::label(&key).map_or(key, str::to_string)
}

/// The catalog sentence for a row's reason: a decided row's default
/// reason or a locked row's lock reason, its values passed through the
/// surface's `escape`. `None` for a row with no reason and for an
/// informational row.
pub fn reason_sentence(disposition: &Disposition, escape: Escape<'_>) -> Option<String> {
    match disposition {
        Disposition::Decided {
            reason: Some(reason),
            ..
        } => Some(catalog::sentence_with(reason, escape)),
        Disposition::Locked { reason } => Some(catalog::sentence_with(reason, escape)),
        Disposition::Decided { reason: None, .. } | Disposition::Informational { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::{Disposition, ReportAdvisory};

    fn snap_with_configs(files: Vec<ConfigFileEntry>) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files,
        });
        snap
    }

    #[test]
    fn collects_every_advisory_variant_and_nothing_else() {
        let snap = snap_with_configs(vec![
            ConfigFileEntry {
                path: "/etc/init.d/legacy-app".into(),
                disposition: Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        AdvisoryType::Modernization,
                        "sysvinit script — port to a systemd unit",
                    )),
                },
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/alternatives/java".into(),
                disposition: Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        AdvisoryType::CrossTreeSymlink,
                        "symlink crosses into /usr",
                    )),
                },
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/httpd/conf/httpd.conf".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/motd".into(),
                disposition: Disposition::excluded(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/hosts".into(),
                disposition: Disposition::informational(),
                ..Default::default()
            },
        ]);

        let advisories = config_advisories(&snap);

        assert_eq!(
            advisories.len(),
            2,
            "only advisory dispositions are advisories: {advisories:?}"
        );
        assert_eq!(advisories[0].path, "/etc/init.d/legacy-app");
        assert_eq!(advisories[0].advisory_type, &AdvisoryType::Modernization);
        assert_eq!(
            advisories[0].rationale,
            "sysvinit script — port to a systemd unit"
        );
        assert_eq!(advisories[1].path, "/etc/alternatives/java");
        assert_eq!(advisories[1].advisory_type, &AdvisoryType::CrossTreeSymlink);
    }

    #[test]
    fn absent_config_section_yields_no_advisories() {
        assert!(config_advisories(&InspectionSnapshot::new()).is_empty());
    }

    #[test]
    fn labels_come_from_the_catalog_for_both_advisory_sets() {
        for (label, key) in [
            (catalog_label(&AdvisoryType::Modernization), "modernization"),
            (
                catalog_label(&AdvisoryType::CrossTreeSymlink),
                "cross_tree_symlink",
            ),
            (
                catalog_label(&AdvisoryType::UnbackedVarDir),
                "unbacked_var_dir",
            ),
            (
                catalog_label(&AdvisoryType::ContentNotCaptured),
                "content_not_captured",
            ),
            (catalog_label(&CarryAdvisory::FullShadow), "full_shadow"),
        ] {
            assert_eq!(Some(label.as_str()), catalog::label(key), "{key}");
            assert_ne!(label, key, "a label is not the wire key");
        }
    }

    #[test]
    fn a_reason_is_its_catalog_sentence() {
        use inspectah_core::defaults::reasons::{DefaultReason, LockReason};
        let reason = DefaultReason::RuntimeUpdater;
        assert_eq!(
            reason_sentence(
                &Disposition::decided(false, Some(reason.clone())),
                &no_escape
            ),
            Some(catalog::sentence(&reason))
        );
        let lock = LockReason::IncompatibleService;
        assert_eq!(
            reason_sentence(
                &Disposition::Locked {
                    reason: lock.clone()
                },
                &no_escape
            ),
            Some(catalog::sentence(&lock))
        );
        assert_eq!(reason_sentence(&Disposition::included(), &no_escape), None);
        assert_eq!(
            reason_sentence(&Disposition::informational(), &no_escape),
            None
        );
    }
}
