use crate::types::aggregate::RepoSourceEntry;
use crate::types::completeness::Completeness;
use crate::types::config::ConfigSection;
use crate::types::containers::ContainerSection;
use crate::types::kernelboot::KernelBootSection;
use crate::types::network::NetworkSection;
use crate::types::nonrpm::{NonRpmSoftwareSection, UnmanagedFileSection};
use crate::types::os::{OsRelease, SystemType};
use crate::types::ownership::OwnershipSection;
use crate::types::preflight::PreflightResult;
use crate::types::redaction::{RedactionFinding, RedactionHint, RedactionState, SecretInPlace};
use crate::types::rpm::RpmSection;
use crate::types::scheduled::ScheduledTaskSection;
use crate::types::selinux::SelinuxSection;
use crate::types::storage::StorageSection;
use crate::types::units::UnitSection;
use crate::types::users::UserGroupSection;
use crate::types::warnings::Warning;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 45;

/// `meta["hostname_source"]` on a snapshot whose name was set by the
/// `INSPECTAH_HOSTNAME` override rather than read from the host. The
/// override spec (`process-docs/specs/proposed/2026-11-05-inspectah-hostname-override.md`)
/// fixes the value; a fleet's host records read it (spec § 6.11 of the
/// aggregate contract convergence).
pub const HOSTNAME_OVERRIDE_SOURCE: &str = "INSPECTAH_HOSTNAME";

/// What a scan or an aggregate read, compared with a base image of the
/// host's own major release. The base and its target are required: a
/// snapshot is never without them ([`InspectionSnapshot::compared_with`]).
///
/// `Default` exists for tests only (the `test-support` feature): an empty
/// base of [`crate::test_support::test_host_release`] and
/// [`crate::test_support::TEST_TARGET_IMAGE`], never a value production
/// code can reach for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectionSnapshot {
    pub schema_version: u32,
    #[serde(default)]
    pub meta: BTreeMap<String, serde_json::Value>,
    pub os_release: Option<OsRelease>,
    #[serde(default)]
    pub system_type: SystemType,
    pub rpm: Option<RpmSection>,
    pub config: Option<ConfigSection>,
    pub units: Option<UnitSection>,
    pub network: Option<NetworkSection>,
    pub storage: Option<StorageSection>,
    pub scheduled_tasks: Option<ScheduledTaskSection>,
    pub containers: Option<ContainerSection>,
    pub non_rpm_software: Option<NonRpmSoftwareSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmanaged_files: Option<UnmanagedFileSection>,
    pub kernel_boot: Option<KernelBootSection>,
    pub selinux: Option<SelinuxSection>,
    pub users_groups: Option<UserGroupSection>,
    /// Owner, group and mode of every host path the export can carry,
    /// and the accounts they name. `None` makes every host-byte write
    /// `Unknown` at render.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ownership: Option<OwnershipSection>,
    #[serde(default)]
    pub preflight: PreflightResult,
    #[serde(default)]
    pub warnings: Vec<Warning>,
    #[serde(default)]
    pub redactions: Vec<RedactionFinding>,
    /// What a `--no-redaction` scan found and left as it was, or such a
    /// host of this fleet: `redactions` holds none of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets_in_place: Vec<SecretInPlace>,
    /// Inspector-emitted hints about content that may need redaction.
    /// Consumed by the redaction engine to supplement pattern-based scanning.
    #[serde(default)]
    pub redaction_hints: Vec<RedactionHint>,
    /// Trust state for snapshot re-rendering. Only FullyRedacted skips redaction on import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redaction_state: Option<RedactionState>,
    /// Artifact completeness based on inspector failure state.
    #[serde(default)]
    pub completeness: Completeness,
    /// Identity of the target image being inspected (canonical ref + resolution strategy).
    pub target_image: crate::baseline::TargetImageIdentity,
    /// The facts read from the target's base image, which every finding
    /// is relative to.
    pub baseline: crate::baseline::BaselineData,
    /// True if this snapshot intentionally retains credential material.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub sensitive_snapshot: bool,
    /// True if password hashes were preserved by operator choice.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub preserved_credentials: bool,
    /// True if SSH authorized keys were preserved by operator choice.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub preserved_ssh_keys: bool,
    /// Subscription data. None if not collected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<crate::types::subscription::SubscriptionSection>,
    /// True if subscription data was preserved by operator choice.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub preserved_subscription: bool,
    /// True if redaction was skipped during scan (aggregate-only, derived from Raw state during merge).
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub redaction_skipped: bool,
    /// Aggregate snapshot metadata. None for single-host snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate_meta: Option<crate::types::aggregate::AggregateSnapshotMeta>,
    /// Repo-source conflicts detected during aggregate merge. Maps `name.arch`
    /// identity keys to the distinct repos with host counts. Empty for
    /// single-host snapshots.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rpm_repo_conflicts: BTreeMap<String, Vec<RepoSourceEntry>>,
}

impl InspectionSnapshot {
    /// A snapshot of this schema compared with `baseline`, read from
    /// `target_image`, that records nothing else yet.
    pub fn compared_with(
        target_image: crate::baseline::TargetImageIdentity,
        baseline: crate::baseline::BaselineData,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            meta: BTreeMap::new(),
            os_release: None,
            system_type: SystemType::default(),
            rpm: None,
            config: None,
            units: None,
            network: None,
            storage: None,
            scheduled_tasks: None,
            containers: None,
            non_rpm_software: None,
            unmanaged_files: None,
            kernel_boot: None,
            selinux: None,
            users_groups: None,
            ownership: None,
            preflight: PreflightResult::default(),
            warnings: Vec::new(),
            redactions: Vec::new(),
            secrets_in_place: Vec::new(),
            redaction_hints: Vec::new(),
            redaction_state: None,
            completeness: Completeness::default(),
            target_image,
            baseline,
            sensitive_snapshot: false,
            preserved_credentials: false,
            preserved_ssh_keys: false,
            subscription: None,
            preserved_subscription: false,
            redaction_skipped: false,
            aggregate_meta: None,
            rpm_repo_conflicts: BTreeMap::new(),
        }
    }

    /// A test snapshot of this schema: [`Default`] with
    /// [`SCHEMA_VERSION`].
    #[cfg(any(test, feature = "test-support"))]
    pub fn new() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            ..Default::default()
        }
    }

    /// Whether redaction was skipped (`--no-redaction`) for this scan, or
    /// for any host of this fleet: a merge keeps no `redaction_state` and
    /// records it in `redaction_skipped` alone.
    pub fn is_unredacted(&self) -> bool {
        self.redaction_skipped || self.redaction_state == Some(RedactionState::Raw)
    }

    /// Minimum accepted schema version.
    ///
    /// Held equal to `SCHEMA_VERSION`: the loading contract is an exact
    /// match, not a rolling window.
    ///
    /// Schema 28 renames the `services` section to `units`, the section
    /// that holds every unit kind inspectah models and not services alone.
    /// A schema-27 payload deserializes (serde drops the old key), which is
    /// why the window closes on it anyway. It was collected when the
    /// section held services only, so every socket and timer state the
    /// host had is absent from it with nothing to say so. Only a re-scan
    /// can collect them.
    ///
    /// Schema 29 records the dependency closure of every leaf and auto
    /// package (`rpm.dep_closures`, with the providers it may pick among
    /// in `rpm.dep_alternatives`), and for an aggregate the units
    /// enabled on any host (`units.enabled_on_any_host`). A schema-28
    /// payload deserializes
    /// with neither, and a carried auto package's dependencies then read as
    /// not installed: listed as not carried, left out of the disabled-repo
    /// install that needs them, and their recorded `systemctl` commands
    /// dropped. Only a re-scan records the closures.
    ///
    /// Schema 30 retypes `selinux.boolean_overrides` to the booleans set
    /// persistently on the host (`SelinuxBoolean`), read from the policy
    /// store. An older payload holds free-form objects for the booleans
    /// whose running value differed from the stored one: runtime-only
    /// changes, the inverse of what an image should carry, with every
    /// persistent change missing. Only a re-scan reads the store. Schema
    /// 30 also adds `selinux.disabled_modules` and, for a fleet aggregate,
    /// `selinux.boolean_conflicts`.
    ///
    /// Schema 31 adds the machine-state class: a machine-state disposition,
    /// `config.withheld`, `unmanaged_files.withheld` and the sysctl body
    /// `withheld`. An older payload parses, but its host keytab, SSH host
    /// keys or IQN are ordinary config entries the export copies into the
    /// image, or were dropped by a silent list with nothing to say so.
    /// Only a re-scan classifies them.
    ///
    /// Schema 31 also makes the repo section the one owner of the `.repo`
    /// files and GPG keys it records: their config rows are inventory
    /// shadowed by `Repositories`, a key the scan refused carries
    /// `rejected`, and an aggregate entry merged to one payload records
    /// `payload_hosts`. An older payload's config twins are live and its
    /// rejected keys unmarked, so rendering it would ship a repo file or
    /// key on either of two controls.
    ///
    /// Schema 32 replaces each user's `containerfile_strategy` with one
    /// section switch, `users_groups.local_user_delivery`. An older
    /// payload parses, its delivery defaulting to provisioning, so the
    /// users its operator had the Containerfile create would silently
    /// leave the image. Only a re-scan writes the switch.
    ///
    /// Schema 33 adds the `ownership` section: the owner, group and mode
    /// of every host path the export can carry, and the accounts they
    /// name. An older payload parses with the section absent, and every
    /// host-byte write would then render as `Unknown`, falling back to
    /// root ownership and a narrow mode. Only a re-scan records it.
    ///
    /// Schema 34 makes an unmanaged file's `content_hash` the digest of
    /// the copy the export ships, and empty when nothing ships. An older
    /// payload parses, but its digest may be of the host's file before
    /// redaction, next to a redacted or withheld copy: anyone who knows
    /// the rest of the file can test guesses of the secret against it, and
    /// refine and aggregate would carry it on. Nothing in the payload tells
    /// that digest from a shipped one. Only a re-scan records it.
    ///
    /// Schema 35 replaces every row's disposition with the `Disposition`
    /// format (`decided` with its reason and `edited`, `locked` with its
    /// reason, `informational`), removes the rows' `locked` and
    /// `attention_reason` fields and `kernel_boot.grub_defaults`, and gives
    /// a unit state row the facts `adds_links` and `reads_unknown` in
    /// place of its notes. An older payload's dispositions use
    /// the old `kind` names, which nothing reads, and a lock it records
    /// has no reason. Only a re-scan writes the new format.
    ///
    /// Schema 36 gives a fleet item's prevalence what each host decided on
    /// it: how many hosts included it, how many of those by an edit, how
    /// many made no decision, and the hosts per exclusion reason. An older
    /// aggregate parses with every tally zero, which reads as a fleet that
    /// included nothing, and the tallies cannot be rebuilt from the merged
    /// rows. Only re-scanning and re-aggregating records them. It also
    /// keeps, in `ownership.fleet.variants`, each variant's own owner,
    /// group and mode for a fleet path with more than one variant, so the
    /// selected variant's ship; `ownership.paths` holds the selected one's.
    ///
    /// Schema 37 records the base image's release, accounts, directories
    /// and weak-dependency setting on `baseline`, all required when it is
    /// present, and the host's `%ghost` paths in `rpm.ghost_paths`. An
    /// older baseline holds packages only, so a schema-36 payload does not
    /// deserialize at this version; the facts were read in the base's
    /// container at scan time, and only a re-scan records them.
    ///
    /// Schema 37 also records the SELinux mode as the facts that decide it
    /// (`selinux.mode`: the config, kernel arguments and running mode, one
    /// host's or a fleet's by host name, with `kernel_enforcing` `None` when
    /// the command line's `enforcing=` values conflict), each hand-built
    /// module's CIL (`selinux.custom_modules`, with `redacted`, and
    /// `selinux.module_conflicts` for a fleet's disagreements, each variant
    /// with its `redacted` flag), `selinux.fips_mode` as `None` when the
    /// section or the fleet aggregate did not collect it (a single host
    /// records `false` when `/proc/sys/crypto/fips_enabled` is missing and
    /// `None` when it cannot be read), and the base's SELinux configuration and local policy store in
    /// `baseline.selinux`, required whenever `baseline` is present.
    ///
    /// Schema 38 records every setting the host's `/etc/locale.conf` holds
    /// in `kernel_boot.locale`, as a map from variable name to value, where
    /// 37 held `LANG` alone as a string, and the base's settings in
    /// `baseline.locale`, required whenever `baseline` is present. A
    /// schema-37 payload does not deserialize at this version, and its
    /// `LC_*` settings were never read: only a re-scan records them.
    ///
    /// Schema 39 records every operator kernel argument as a row on every
    /// snapshot: `kernel_boot.argument_tallies`, each with its decision
    /// and the value it ships, and `kernel_boot.argument_order`, the order
    /// of their occurrences, both required. A schema-38 single host has
    /// no rows, and a schema-38 fleet's tallies record no decision, so
    /// neither says what the operator chose; only re-scanning and
    /// re-aggregating records them.
    ///
    /// Schema 40 drops the `/var` directory walk: its lists in the storage
    /// section and the fleet ownership record are gone, with its advisory
    /// type. A schema-39 payload would still deserialize, but the bump
    /// keeps the rule that a type change is a new schema.
    ///
    /// Schema 41 drops the RPM section's own copies of the base,
    /// `rpm.baseline_package_names` and `rpm.base_image`: readers take the
    /// snapshot's `baseline` and `target_image`. A schema-40 payload would
    /// still deserialize, but the bump keeps the same rule.
    ///
    /// Schema 42 settles each fleet user's password, shell, home, sudo
    /// flag and SSH keys across the hosts that have the user, recording
    /// the fields they disagree on in `users_groups.fleet_fields_differ`.
    /// A schema-41 aggregate parses at this version, but its users hold
    /// the first host's values, credentials included, with no record of a
    /// disagreement, and loading never reruns the merge: only
    /// re-aggregating settles them.
    ///
    /// Schema 43 gives a personal crontab's row the file's text, or why
    /// there is none. A schema-42 row holds neither, so the export would
    /// drop the crontab with nothing to say so. Only a re-scan reads it.
    ///
    /// Schema 44 has no certificate findings: redaction leaves a
    /// certificate in place. A schema-43 snapshot with one does not parse,
    /// and it holds placeholders where the host's certificates were. The
    /// finding kinds `removed` and `kept` are new: schema 43 wrote both as
    /// `inline`, which says a placeholder stands for the value.
    ///
    /// Schema 45 has no `lang`, `static`, `version`, `shared_libs`,
    /// `review_status` or `notes` on a non-RPM item, and names every
    /// program's method `ELF binary`. A schema-44 snapshot parses, but its
    /// method holds a guessed language, so in a fleet one program under one
    /// path would read as two versions. It also lists programs in packaged
    /// `/opt` directories and Python environments, which a scan now leaves
    /// out.
    const MIN_SCHEMA: u32 = 45;

    /// Loads a snapshot of exactly this schema version.
    ///
    /// The version is read before the rest, so a payload from another
    /// version is refused as one even when its fields no longer
    /// deserialize. A loaded snapshot passes machine-state validation
    /// ([`crate::machine_state::validate`]): one holding a credential, or a
    /// file row at a machine-state path, is refused. It also holds the repo
    /// ownership invariants ([`crate::repo_ownership::check_repo_ownership`]):
    /// a snapshot that breaks them was edited or written by another
    /// version, and is refused rather than repaired, since a repair would
    /// have to guess the decision a shadow overwrote. Last, it must have
    /// been compared with a base of the host's own major release
    /// ([`SnapshotRefusal`]), as every current scan is.
    pub fn load(json: &str) -> Result<Self, SnapshotError> {
        // The version and the two required comparison fields, read before
        // the rest: a payload without a base or a target gets the
        // catalog's refusal, not serde's missing-field text. `null`
        // counts as absent.
        #[derive(Deserialize)]
        struct Probe {
            schema_version: u32,
            #[serde(default)]
            baseline: Option<serde::de::IgnoredAny>,
            #[serde(default)]
            target_image: Option<serde::de::IgnoredAny>,
        }
        let probe = serde_json::from_str::<Probe>(json)?;
        if !(Self::MIN_SCHEMA..=SCHEMA_VERSION).contains(&probe.schema_version) {
            return Err(SnapshotError::UnsupportedVersion(probe.schema_version));
        }
        let missing = |kind| SnapshotError::Release(SnapshotRefusal::Refused(kind));
        if probe.baseline.is_none() {
            return Err(missing(SnapshotRefusalKind::SnapshotWithoutBaseline));
        }
        if probe.target_image.is_none() {
            return Err(missing(SnapshotRefusalKind::SnapshotWithoutTarget));
        }
        let snap: Self = serde_json::from_str(json)?;
        crate::machine_state::validate(&snap)?;
        crate::repo_ownership::check_repo_ownership(&snap)?;
        snap.check_kernel_arguments()?;
        snap.check_crontabs()?;
        snap.check_compared_with_base()
            .map_err(SnapshotError::Release)?;
        Ok(snap)
    }

    /// The snapshot as the JSON every export writes, after machine-state
    /// validation: the only way a snapshot is written. A snapshot that
    /// fails is a defect, reported with the path and section, and nothing
    /// is written.
    pub fn to_validated_json(&self) -> Result<String, SnapshotError> {
        crate::machine_state::validate(self)?;
        self.check_kernel_arguments()?;
        self.check_crontabs()?;
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// The load gate on what the snapshot was compared with: a host
    /// release, and a base of the host's own major release, the rule the
    /// scan holds (`check_target_release`). The base and target are
    /// required fields, so [`Self::load`] has refused a payload without
    /// either before this runs. A fleet's `os_release` is its first host's
    /// and its `baseline` the one input's it was taken from; validation
    /// has held every input to one major release, so the same check is
    /// right for both.
    fn check_compared_with_base(&self) -> Result<(), SnapshotRefusal> {
        let Some(source) = &self.os_release else {
            return Err(SnapshotRefusal::Refused(
                SnapshotRefusalKind::SnapshotWithoutSourceRelease,
            ));
        };
        crate::baseline::check_target_release(
            source,
            &self.target_image.image_ref,
            &self.baseline.release,
        )
        .map_err(SnapshotRefusal::Target)
    }

    /// The kernel argument rows' load checks (kernel argument rows spec
    /// § 5.1, [`KernelBootSection::check_arguments`]).
    fn check_kernel_arguments(&self) -> Result<(), SnapshotError> {
        let Some(kernel) = &self.kernel_boot else {
            return Ok(());
        };
        kernel
            .check_arguments(self.aggregate_meta.is_none())
            .map_err(|(name, rule)| SnapshotError::KernelArgument { name, rule })
    }

    /// Every cron row holds a personal crontab exactly when it is one
    /// ([`crate::types::scheduled::CronJob::check_crontab`]).
    fn check_crontabs(&self) -> Result<(), SnapshotError> {
        for job in self.scheduled_tasks.iter().flat_map(|s| &s.cron_jobs) {
            job.check_crontab().map_err(|rule| SnapshotError::Crontab {
                path: job.path.clone(),
                rule,
            })?;
        }
        Ok(())
    }
}

/// Every field empty, schema version 0, compared with an empty base of
/// [`crate::test_support::test_host_release`] read from
/// [`crate::test_support::TEST_TARGET_IMAGE`]. Tests only.
#[cfg(any(test, feature = "test-support"))]
impl Default for InspectionSnapshot {
    fn default() -> Self {
        Self {
            schema_version: 0,
            ..Self::compared_with(
                crate::test_support::test_target(),
                crate::test_support::test_base(),
            )
        }
    }
}

/// Why a snapshot that parses is refused at load because of what it was
/// compared with. Serializes as the catalog message it holds, so
/// [`crate::catalog::sentence`] words either kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum SnapshotRefusal {
    /// A base or target the snapshot does not record.
    Refused(SnapshotRefusalKind),
    /// A base of another major release, or one whose release is
    /// unreadable: the scan's own refusal.
    Target(crate::baseline::ScanRefusal),
}

impl std::fmt::Display for SnapshotRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::catalog::sentence(self))
    }
}

/// What a snapshot lacks for the load gate. Tagged `kind` with its wire
/// name; its sentence is in the catalog. A current scan writes all three,
/// so only a snapshot from an older version, or edited, is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SnapshotRefusalKind {
    /// No `baseline`: the scan read no base image.
    SnapshotWithoutBaseline,
    /// No `target_image`.
    SnapshotWithoutTarget,
    /// No `os_release` for the host.
    SnapshotWithoutSourceRelease,
}

/// What to do about a snapshot whose schema this release does not accept.
fn way_forward(schema_version: u32) -> &'static str {
    if schema_version > SCHEMA_VERSION {
        "open it with the newer release that made it"
    } else {
        "scan the host again with this release"
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    #[error(
        "unsupported schema version: {0} (accepted: {max}); {way_forward}",
        max = crate::snapshot::SCHEMA_VERSION,
        way_forward = way_forward(*.0)
    )]
    UnsupportedVersion(u32),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// The snapshot holds a credential, or a file row at a machine-state
    /// path. Never repaired. Both the writer and the loader raise it, and a
    /// new scan helps only the second.
    #[error(
        "machine-state check failed at {path} ({section}): {why}. If this snapshot was edited or \
         written by another version, re-scan the host. If a scan or an aggregate stopped here, \
         running it again gives the same result: please report it as a bug, with this message"
    )]
    MachineState {
        path: String,
        section: String,
        why: String,
    },
    /// The snapshot breaks the repo ownership invariants. Never repaired:
    /// re-scan, or re-aggregate.
    #[error(
        "{0}. inspectah always writes snapshots that hold this; this one was edited or written \
         by another version. Re-scan the host, or re-aggregate the scans."
    )]
    RepoOwnership(#[from] crate::repo_ownership::RepoOwnershipViolation),
    /// A kernel argument row breaks a load check. Never repaired: re-scan,
    /// or re-aggregate.
    #[error(
        "kernel argument {name}: {rule}. inspectah always writes snapshots that hold this; this \
         one was edited or written by another version. Re-scan the host, or re-aggregate the scans."
    )]
    KernelArgument {
        name: String,
        rule: crate::types::kernelboot::KernelArgumentRule,
    },
    /// A cron row holds a personal crontab and is not one, or the other
    /// way round. Never repaired: re-scan, or re-aggregate.
    #[error(
        "cron file {path}: {rule}. inspectah always writes snapshots that hold this; this one \
         was edited or written by another version. Re-scan the host, or re-aggregate the scans."
    )]
    Crontab {
        path: String,
        rule: crate::types::scheduled::CrontabRule,
    },
    /// The snapshot was not compared with a base of the host's own major
    /// release. Never repaired: re-scan.
    #[error("{0}")]
    Release(SnapshotRefusal),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::baseline::{
        BaselineData, BaselinePackageEntry, ResolutionStrategy, TargetImageIdentity,
    };
    use crate::types::Disposition;
    use crate::types::rpm::{PackageEntry, PackageState};

    #[test]
    fn test_empty_snapshot_roundtrip() {
        let snap = InspectionSnapshot {
            schema_version: SCHEMA_VERSION,
            ..Default::default()
        };
        let json = serde_json::to_string_pretty(&snap).unwrap();
        let parsed: InspectionSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(snap.schema_version, parsed.schema_version);
        assert_eq!(snap.system_type, parsed.system_type);
    }

    #[test]
    fn test_snapshot_with_rpm_section() {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "httpd".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let json = serde_json::to_string(&snap).unwrap();
        let parsed: InspectionSnapshot = serde_json::from_str(&json).unwrap();
        assert!(parsed.rpm.is_some());
        assert_eq!(parsed.rpm.unwrap().packages_added[0].name, "httpd");
    }

    #[test]
    fn test_snapshot_carries_trust_state() {
        let mut snap = InspectionSnapshot::new();
        snap.redaction_state = Some(RedactionState::FullyRedacted {
            redacted_by: "inspectah 0.8.0".into(),
            config_hash: "abc123".into(),
        });
        snap.completeness = Completeness::Complete;
        let json = serde_json::to_string(&snap).unwrap();
        let parsed: InspectionSnapshot = serde_json::from_str(&json).unwrap();
        assert!(parsed.redaction_state.is_some());
        assert_eq!(parsed.completeness, Completeness::Complete);
    }

    #[test]
    fn test_current_version_loads() {
        let json = format!(
            r#"{{"schema_version": {}, "meta": {{}}, "system_type": "package-mode", "preflight": {{"status": "ok"}}, "warnings": [], "redactions": []}}"#,
            SCHEMA_VERSION
        );
        let snap = InspectionSnapshot::load(&compared_json(&json)).unwrap();
        assert_eq!(snap.schema_version, SCHEMA_VERSION);
    }

    /// `--from-snapshot` re-render reads dispositions straight out of JSON.
    /// Findings whose disposition key is absent must not arrive as
    /// actionable-and-included, or a re-render bakes inventory-only network
    /// items and an undecided tuned profile into the Containerfile.
    #[test]
    fn load_defaults_absent_dispositions_to_non_included() {
        let json = format!(
            r#"{{
                "schema_version": {SCHEMA_VERSION},
                "network": {{
                    "connections": [{{"path": "/etc/sysconfig/network-scripts/ifcfg-eth0",
                                      "name": "eth0"}}],
                    "firewall_zones": [{{"path": "/etc/firewalld/zones/public.xml",
                                         "name": "public"}}],
                    "firewall_direct_rules": [{{"ipv": "ipv4", "table": "filter",
                                                "chain": "INPUT"}}]
                }},
                "kernel_boot": {{"tuned_active": "my-custom-profile",
                                "argument_tallies": [], "argument_order": []}}
            }}"#
        );
        let snap = InspectionSnapshot::load(&compared_json(&json)).unwrap();

        let network = snap.network.expect("network section present in fixture");
        assert!(network.connections[0].disposition.is_inventory());
        assert!(network.firewall_zones[0].disposition.is_inventory());
        assert!(network.firewall_direct_rules[0].disposition.is_inventory());

        let kernel_boot = snap
            .kernel_boot
            .expect("kernel_boot section present in fixture");
        assert!(
            !kernel_boot.tuned_disposition.is_included(),
            "absent tuned_disposition must not survive load() as included"
        );
    }

    #[test]
    fn test_old_version_rejected() {
        let json = r#"{"schema_version": 16, "meta": {}, "system_type": "package-mode", "preflight": {"status": "ok"}, "warnings": [], "redactions": []}"#;
        let result = InspectionSnapshot::load(json);
        assert!(result.is_err(), "old schema versions must be rejected");
    }

    #[test]
    fn test_future_version_rejected() {
        let future = SCHEMA_VERSION + 1;
        let json = format!(
            r#"{{"schema_version": {future}, "meta": {{}}, "system_type": "package-mode", "preflight": {{"status": "ok"}}, "warnings": [], "redactions": []}}"#
        );
        let result = InspectionSnapshot::load(&compared_json(&json));
        assert!(
            matches!(result, Err(SnapshotError::UnsupportedVersion(v)) if v == future),
            "future versions must be rejected, not silently partially-deserialized: {result:?}"
        );
        let message = result.unwrap_err().to_string();
        assert!(
            message.ends_with("; open it with the newer release that made it"),
            "{message}"
        );
    }

    #[test]
    fn test_snapshot_with_target_image_and_baseline() {
        let mut snap = InspectionSnapshot::new();
        snap.target_image = TargetImageIdentity {
            image_ref: "quay.io/fedora/fedora-bootc:41".to_string(),
            strategy: ResolutionStrategy::OsRelease,
        };

        let mut packages = std::collections::BTreeMap::new();
        packages.insert(
            "systemd".to_string(),
            BaselinePackageEntry {
                name: "systemd".to_string(),
                epoch: Some("0".to_string()),
                version: "256.7".to_string(),
                release: "1.fc41".to_string(),
                arch: "x86_64".to_string(),
            },
        );

        snap.baseline = BaselineData {
            image_digest: "sha256:abc123def456".to_string(),
            packages,
            extracted_at: "2026-05-16T12:00:00Z".to_string(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let json = serde_json::to_string(&snap).unwrap();
        let parsed: InspectionSnapshot = serde_json::from_str(&json).unwrap();

        assert_eq!(
            parsed.target_image.image_ref,
            "quay.io/fedora/fedora-bootc:41"
        );
        assert_eq!(parsed.baseline.packages.len(), 1);
    }

    #[test]
    fn test_target_image_stores_normalized_ref() {
        let mut snap = InspectionSnapshot::new();
        snap.target_image = TargetImageIdentity {
            image_ref: "quay.io/fedora/fedora-bootc:41".to_string(),
            strategy: ResolutionStrategy::OsRelease,
        };

        let json = serde_json::to_string(&snap).unwrap();
        let parsed: InspectionSnapshot = serde_json::from_str(&json).unwrap();

        assert_eq!(
            parsed.target_image.image_ref,
            "quay.io/fedora/fedora-bootc:41"
        );
    }

    #[test]
    fn test_snapshot_with_aggregate_meta_roundtrip() {
        use std::collections::BTreeMap;

        let mut snap = InspectionSnapshot::new();
        snap.aggregate_meta = Some(crate::types::aggregate::AggregateSnapshotMeta {
            label: "web-tier".into(),
            host_count: 25,
            hostnames: vec!["web-01".into(), "web-02".into()],
            merged_at: "2026-05-20T15:30:00Z".into(),
            baseline_provisional: true,
            section_host_counts: BTreeMap::from([("rpm".into(), 25usize), ("config".into(), 23)]),
            hosts: Vec::new(),
        });
        let json = serde_json::to_string(&snap).unwrap();
        let parsed: InspectionSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(snap.aggregate_meta, parsed.aggregate_meta);
    }

    #[test]
    fn test_snapshot_without_aggregate_meta_omits_field() {
        let snap = InspectionSnapshot::new();
        let json = serde_json::to_string(&snap).unwrap();
        assert!(!json.contains("aggregate_meta"));
    }

    #[test]
    fn test_snapshot_with_subscription() {
        use crate::types::subscription::{SubscriptionFile, SubscriptionSection};
        let expiry = time::OffsetDateTime::from_unix_timestamp(1_723_680_000).unwrap();
        let mut snap = compared_with(rhel("9.8"));
        snap.subscription = Some(SubscriptionSection {
            entitlement_certs: vec![SubscriptionFile {
                path: "/etc/pki/entitlement/123.pem".into(),
                content: "base64data".into(),
                size_bytes: 1024,
                cert_expiry: Some(expiry),
            }],
            ..Default::default()
        });
        snap.preserved_subscription = true;
        snap.sensitive_snapshot = true;
        let json = serde_json::to_string(&snap).unwrap();
        let parsed = InspectionSnapshot::load(&json).unwrap();
        assert!(parsed.subscription.is_some());
        assert!(parsed.preserved_subscription);
    }

    #[test]
    fn test_v17_snapshot_rejected() {
        let json = r#"{"schema_version": 17, "meta": {}, "system_type": "package-mode", "preflight": {"status": "ok"}, "warnings": [], "redactions": []}"#;
        let result = InspectionSnapshot::load(json);
        assert!(result.is_err());
    }

    #[test]
    fn redaction_skipped_round_trip() {
        let mut snap = InspectionSnapshot::new();
        snap.redaction_skipped = true;
        snap.sensitive_snapshot = true;
        snap.redaction_state = Some(RedactionState::Raw);

        let json = serde_json::to_string(&snap).unwrap();
        let parsed: InspectionSnapshot = serde_json::from_str(&json).unwrap();
        assert!(parsed.redaction_skipped);
        assert!(parsed.sensitive_snapshot);
        assert_eq!(parsed.redaction_state, Some(RedactionState::Raw));
    }

    #[test]
    fn redaction_skipped_defaults_false() {
        let snap = InspectionSnapshot::new();
        assert!(!snap.redaction_skipped);
    }

    fn release(id: &str, name: &str, version_id: &str) -> OsRelease {
        OsRelease {
            id: id.to_string(),
            name: name.to_string(),
            version_id: version_id.to_string(),
            ..Default::default()
        }
    }

    /// A RHEL 9.8 host compared with `base`, as a scan writes it.
    fn compared_with(base: OsRelease) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.os_release = Some(release("rhel", "Red Hat Enterprise Linux", "9.8"));
        snap.target_image = TargetImageIdentity {
            image_ref: "registry.redhat.io/rhel9/rhel-bootc:latest".to_string(),
            strategy: ResolutionStrategy::OsRelease,
        };
        snap.baseline = BaselineData {
            image_digest: "sha256:abc".to_string(),
            packages: Default::default(),
            extracted_at: "2026-12-16T00:00:00Z".to_string(),
            release: base,
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };
        snap
    }

    /// `json`, a snapshot, with the host release, target and base of
    /// [`compared_with`] a RHEL 9.8 base.
    fn compared_json(json: &str) -> String {
        let mut value: serde_json::Value = serde_json::from_str(json).unwrap();
        let base = serde_json::to_value(compared_with(rhel("9.8"))).unwrap();
        for key in ["os_release", "target_image", "baseline"] {
            value[key] = base[key].clone();
        }
        value.to_string()
    }

    fn rhel(version_id: &str) -> OsRelease {
        release("rhel", "Red Hat Enterprise Linux", version_id)
    }

    /// The load gate: a snapshot is refused unless it was compared with a
    /// base of the host's own major release, for one host and a fleet.
    #[test]
    fn load_refuses_a_snapshot_not_compared_with_a_same_major_base() {
        use crate::baseline::ScanRefusal;
        type Edit = fn(&mut InspectionSnapshot);
        let mismatch = |target_release: Option<&str>| {
            Some(SnapshotRefusal::Target(ScanRefusal::TargetMajorMismatch {
                target_image: "registry.redhat.io/rhel9/rhel-bootc:latest".to_string(),
                target_release: target_release.map(str::to_string),
                source_release: "RHEL 9.8".to_string(),
                source_major: "RHEL 9".to_string(),
            }))
        };
        let cases: Vec<(&str, OsRelease, Edit, Option<SnapshotRefusal>)> = vec![
            ("same major, lower minor", rhel("9.6"), |_| {}, None),
            (
                "cross-distro, same major",
                release("centos", "CentOS Stream", "9"),
                |_| {},
                None,
            ),
            (
                "a fleet takes its release from its first host",
                rhel("9.8"),
                |s| {
                    s.aggregate_meta = Some(crate::types::aggregate::AggregateSnapshotMeta {
                        label: "web".into(),
                        host_count: 2,
                        hostnames: vec!["a".into(), "b".into()],
                        merged_at: "2026-12-16T00:00:00Z".into(),
                        baseline_provisional: false,
                        section_host_counts: Default::default(),
                        hosts: Vec::new(),
                    })
                },
                None,
            ),
            (
                "no host release",
                rhel("9.8"),
                |s| s.os_release = None,
                Some(SnapshotRefusal::Refused(
                    SnapshotRefusalKind::SnapshotWithoutSourceRelease,
                )),
            ),
            (
                "another major",
                rhel("10.2"),
                |_| {},
                mismatch(Some("RHEL 10.2")),
            ),
            ("base release unreadable", rhel(""), |_| {}, mismatch(None)),
        ];
        for (case, base, edit, expected) in cases {
            let mut snap = compared_with(base);
            edit(&mut snap);
            let json = serde_json::to_string(&snap).unwrap();
            match (InspectionSnapshot::load(&json), expected) {
                (Ok(_), None) => {}
                (Err(SnapshotError::Release(got)), Some(want)) => assert_eq!(got, want, "{case}"),
                (got, want) => panic!("{case}: got {got:?}, want {want:?}"),
            }
        }
    }

    /// A payload with no `baseline` or no `target_image`, or either written
    /// as `null`, gets the catalog's refusal before the rest is read, not
    /// serde's missing-field error; one of another schema version gets the
    /// version refusal first.
    #[test]
    fn a_payload_without_a_base_or_target_is_refused_before_it_parses() {
        let snap = compared_with(rhel("9.6"));
        let value = serde_json::to_value(&snap).unwrap();
        let without = SnapshotRefusalKind::SnapshotWithoutBaseline;
        let no_target = SnapshotRefusalKind::SnapshotWithoutTarget;
        for (field, kind) in [("baseline", without), ("target_image", no_target)] {
            for null in [false, true] {
                let mut payload = value.clone();
                let fields = payload.as_object_mut().unwrap();
                if null {
                    fields.insert(field.into(), serde_json::Value::Null);
                } else {
                    fields.remove(field);
                }
                match InspectionSnapshot::load(&payload.to_string()) {
                    Err(SnapshotError::Release(got)) => {
                        assert_eq!(got, SnapshotRefusal::Refused(kind), "{field}, null {null}")
                    }
                    other => panic!("{field}, null {null}: {other:?}"),
                }
                payload["schema_version"] = serde_json::json!(SCHEMA_VERSION - 1);
                assert!(
                    matches!(
                        InspectionSnapshot::load(&payload.to_string()),
                        Err(SnapshotError::UnsupportedVersion(_))
                    ),
                    "{field}, null {null}: the version is read first"
                );
            }
        }
    }

    /// A refusal prints its catalog sentence, not a wire key.
    #[test]
    fn a_load_refusal_prints_the_catalog_sentence() {
        let refusal = SnapshotRefusal::Refused(SnapshotRefusalKind::SnapshotWithoutBaseline);
        let text = SnapshotError::Release(refusal.clone()).to_string();
        assert_eq!(text, crate::catalog::sentence(&refusal));
        assert!(!text.contains("snapshot_without_baseline"), "{text}");
    }
}
