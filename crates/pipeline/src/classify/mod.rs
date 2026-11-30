//! The classifier: each row's triage bucket, its primary reason and its
//! annotations, decided from the snapshot alone.
//!
//! Every function here reads an [`InspectionSnapshot`] and returns one
//! [`Classified`] per row, in the snapshot's row order, keyed by the row's
//! natural key. Nothing here builds a display row: refine builds its
//! `Refined*` types from this result and adds its own projection fields.

mod types;

#[cfg(test)]
mod tests;

pub use types::{
    AggregateBucket, AggregateTriage, Prevalence, Triage, TriageAnnotation, TriageBucket,
    TriageReason, TriageTag, UNRESOLVED_REDACTION_HINT,
};

use std::collections::{HashMap, HashSet};

use inspectah_core::defaults::reasons::LockReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigCategory, ConfigFileKind};
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::rpm::{
    PackageEntry, PackageState, VersionChange, VersionChangeDirection,
};
use inspectah_core::types::units::{PresetDefault, UnitName, UnitState, UnitStateChange};

/// One row's classification: the row's key and its triage tag.
#[derive(Debug, Clone, PartialEq)]
pub struct Classified<K> {
    /// The row's natural key: `name.arch` for a package, the path for a
    /// config file, a drop-in or a quadlet, the unit name for a service
    /// state change, the app id for a flatpak, the active profile for
    /// tuned.
    pub key: K,
    /// The row's bucket, primary reason and annotations.
    pub tag: TriageTag,
}

impl<K> Classified<K> {
    fn single_host(key: K, bucket: TriageBucket, reason: TriageReason) -> Self {
        Self::annotated(key, bucket, reason, Vec::new())
    }

    fn annotated(
        key: K,
        bucket: TriageBucket,
        reason: TriageReason,
        annotations: Vec<TriageAnnotation>,
    ) -> Self {
        Self {
            key,
            tag: tag(bucket, reason, annotations),
        }
    }
}

fn tag(
    bucket: TriageBucket,
    reason: TriageReason,
    annotations: Vec<TriageAnnotation>,
) -> TriageTag {
    TriageTag {
        triage: Triage::SingleHost(bucket),
        primary_reason: reason,
        annotations,
    }
}

const SENSITIVE_PATHS: &[&str] = &[
    "/etc/shadow",
    "/etc/gshadow",
    "/etc/ssh/",
    "/etc/pki/",
    "/etc/ssl/",
    "/etc/security/",
];

fn is_sensitive_path(path: &str) -> bool {
    SENSITIVE_PATHS.iter().any(|s| path.starts_with(s))
}

/// Well-known OS-default path prefixes in sensitive directories.
///
/// Files at these paths are delivered by standard RPM packages (ca-certificates,
/// openssh-server, pam, openssl, fwupd, nss-tools, etc.) as regular files, not
/// `%config`. The config inspector classifies them as `Unowned` because they
/// aren't tracked by `rpm -Vc`, but on a stock system they are package defaults.
///
/// Suppresses the SensitivePath annotation so these stock files don't add noise.
const OS_DEFAULT_SENSITIVE_PREFIXES: &[&str] = &[
    // ca-certificates, p11-kit-trust
    "/etc/pki/ca-trust/",
    // centos-stream-release, redhat-release
    "/etc/pki/rpm-gpg/",
    // fwupd
    "/etc/pki/fwupd/",
    "/etc/pki/fwupd-metadata/",
    // nss-softokn, nss-tools
    "/etc/pki/nssdb/",
    // openssl
    "/etc/ssl/",
    // pam
    "/etc/security/",
    // openssh-server, openssh-clients
    "/etc/ssh/ssh_config.d/",
    "/etc/ssh/sshd_config.d/",
];

/// Exact paths that are OS defaults in sensitive directories.
const OS_DEFAULT_SENSITIVE_EXACT: &[&str] = &["/etc/ssh/moduli", "/etc/ssh/ssh_config"];

/// Returns true when the path is a well-known OS default inside a sensitive
/// directory. These files should NOT get a SensitivePath annotation.
fn is_os_default_sensitive(path: &str) -> bool {
    OS_DEFAULT_SENSITIVE_PREFIXES
        .iter()
        .any(|p| path.starts_with(p))
        || OS_DEFAULT_SENSITIVE_EXACT.contains(&path)
}

/// Boot-chain packages that conflict with bootc's bootloader management.
/// These are unconditionally excluded and locked.
const PLATFORM_PLUMBING_PREFIXES: &[&str] = &["grub2-", "grubby", "shim-", "efibootmgr"];

/// High-confidence installer noise that would never be intentionally
/// selected via group-install or kickstart.
const INSTALLER_NOISE_PATTERNS: &[&str] = &[
    "-fonts",
    "-fonts-common",
    "fonts-filesystem",
    "default-fonts-",
    "lshw",
    "lsscsi",
    "libsysfs",
    "initscripts-",
    "prefixdevname",
    "rootfiles",
    "kernel-tools",
    "dracut-config-rescue",
    "mtools",
    "biosdevname",
];

/// Packages that can promote on config-modified signal alone
/// (no service signal required).
const CONFIG_ONLY_PROMOTION: &[&str] = &["sudo", "logrotate", "chrony", "sssd", "pam"];

fn is_platform_plumbing(name: &str) -> bool {
    PLATFORM_PLUMBING_PREFIXES
        .iter()
        .any(|p| name.starts_with(p) || name == *p)
}

fn is_installer_noise(name: &str) -> bool {
    INSTALLER_NOISE_PATTERNS.iter().any(|pattern| {
        if pattern.starts_with('-') {
            // suffix match: "-fonts" matches "google-noto-sans-vf-fonts"
            name.ends_with(pattern)
        } else if pattern.ends_with('-') {
            // prefix match: "initscripts-" matches "initscripts-service"
            name.starts_with(pattern)
        } else {
            // exact or prefix match: "kernel-tools" matches "kernel-tools" and "kernel-tools-libs"
            name == *pattern || name.starts_with(&format!("{}-", pattern))
        }
    })
}

fn is_config_only_promotable(name: &str) -> bool {
    CONFIG_ONLY_PROMOTION.contains(&name)
}

/// Reclassify anaconda-sourced packages that survived baseline subtraction.
/// Runs as a post-pass after the main classify_packages logic.
/// The disposition a package row's primary reason sets, or `None` when
/// the reason leaves the row's own.
///
/// Only the anaconda tiers and an `@commandline` package whose files the
/// config section captured decide a package's disposition; every other
/// reason keeps the snapshot's.
pub fn package_disposition(reason: &TriageReason) -> Option<Disposition> {
    match reason {
        TriageReason::PackagePlatformPlumbing => Some(Disposition::Locked {
            reason: LockReason::InstallerPlatform,
        }),
        TriageReason::PackageInstallerDefault | TriageReason::PackageConfigCaptured => {
            Some(Disposition::excluded())
        }
        TriageReason::PackageInstallerPromotedService
        | TriageReason::PackageInstallerPromotedConfig
        | TriageReason::PackageInstallerAmbiguous
        | TriageReason::PackageInstallerEvidenceUnavailable => Some(Disposition::included()),
        _ => None,
    }
}

/// Reclassify anaconda-sourced packages that survived baseline subtraction.
/// Runs as a post-pass after the main classify_packages logic.
fn apply_anaconda_classification(
    rows: &mut [Classified<String>],
    entries: &[PackageEntry],
    snap: &InspectionSnapshot,
) {
    let user_enabled_service_packages = build_user_enabled_service_set(snap);
    let modified_config_packages = build_modified_config_set(snap);
    let has_services = snap.units.is_some();
    let has_config = snap.config.is_some()
        && snap
            .rpm
            .as_ref()
            .is_some_and(|r| !r.file_ownership.is_empty());

    // Detect per-package evidence degradation: services with missing
    // owning_package or modified configs without a file_ownership join.
    // When degraded, Tier 3 (noise exclusion) is unsafe because we
    // can't rule out that the package has a promotable service/config
    // we simply failed to attribute.
    let has_unattributed_services = snap.units.as_ref().is_some_and(|svc| {
        svc.state_changes
            .iter()
            .any(|s| s.unit().owning_package().is_none())
    });
    let has_orphaned_modified_configs = has_config
        && snap.config.as_ref().is_some_and(|config| {
            let owned_paths: HashSet<&str> = snap
                .rpm
                .as_ref()
                .map(|r| {
                    r.file_ownership
                        .iter()
                        .flat_map(|o| o.paths.iter().map(|p| p.as_str()))
                        .collect()
                })
                .unwrap_or_default();
            config.files.iter().any(|f| {
                f.kind == ConfigFileKind::RpmOwnedModified && !owned_paths.contains(f.path.as_str())
            })
        });
    let evidence_degraded = has_unattributed_services || has_orphaned_modified_configs;

    for (row, entry) in rows.iter_mut().zip(entries) {
        if entry.source_repo != "anaconda" {
            continue;
        }

        let name = &entry.name;

        // Tier 1: platform plumbing — always wins, even over stronger signals
        if is_platform_plumbing(name) {
            row.tag = tag(
                TriageBucket::Baseline,
                TriageReason::PackagePlatformPlumbing,
                vec![],
            );
            continue;
        }

        // Precedence check: skip if existing classification is stronger
        let dominated_reason = matches!(
            row.tag.primary_reason,
            TriageReason::PackageUserAdded | TriageReason::PackageProvenanceUnavailable
        );
        if !dominated_reason {
            continue;
        }

        // Evidence availability: if service or config sections are missing,
        // or file_ownership is empty (needed for config-to-package joins),
        // we cannot evaluate promotion. Preserve the existing classification
        // (PackageUserAdded or PackageProvenanceUnavailable) — do NOT
        // reclassify, do NOT fall through to Tiers 2-4.
        if !has_services || !has_config {
            continue;
        }

        // Tier 2 Path A: dual-signal promotion (user-enabled service + modified config)
        if user_enabled_service_packages.contains(name.as_str())
            && modified_config_packages.contains(name.as_str())
        {
            row.tag = tag(
                TriageBucket::Site,
                TriageReason::PackageInstallerPromotedService,
                vec![],
            );
            continue;
        }

        // Tier 2 Path B: config-only promotion (curated list)
        if is_config_only_promotable(name) && modified_config_packages.contains(name.as_str()) {
            row.tag = tag(
                TriageBucket::Site,
                TriageReason::PackageInstallerPromotedConfig,
                vec![],
            );
            continue;
        }

        // Tier 3: installer noise — only safe when evidence is complete.
        // When evidence is degraded (missing owning_package or orphaned
        // modified configs), we can't rule out that this package has a
        // promotable service/config we failed to attribute. Fall to
        // Tier 4 (include=true) instead of excluding.
        if is_installer_noise(name) && !evidence_degraded {
            row.tag = tag(
                TriageBucket::Baseline,
                TriageReason::PackageInstallerDefault,
                vec![],
            );
            continue;
        }

        // Tier 4: ambiguous — may be group-install or kickstart intent.
        // Also catches noise-pattern packages when evidence is degraded.
        row.tag = tag(
            TriageBucket::Investigate,
            if evidence_degraded && is_installer_noise(name) {
                TriageReason::PackageInstallerEvidenceUnavailable
            } else {
                TriageReason::PackageInstallerAmbiguous
            },
            vec![],
        );
    }
}

fn build_user_enabled_service_set(snap: &InspectionSnapshot) -> HashSet<&str> {
    let mut set = HashSet::new();
    if let Some(services) = &snap.units {
        for svc in &services.state_changes {
            if svc.current_state() == UnitState::Enabled
                && svc.default_state != Some(PresetDefault::Enable)
                && let Some(pkg) = svc.unit().owning_package()
            {
                set.insert(pkg);
            }
        }
    }
    set
}

fn build_modified_config_set(snap: &InspectionSnapshot) -> HashSet<&str> {
    let mut set = HashSet::new();
    if let Some(config) = &snap.config
        && let Some(rpm) = &snap.rpm
    {
        for ownership in &rpm.file_ownership {
            for config_file in &config.files {
                if config_file.kind == ConfigFileKind::RpmOwnedModified
                    && ownership.paths.contains(&config_file.path)
                {
                    set.insert(ownership.package_name.as_str());
                }
            }
        }
    }
    set
}

/// Classify `rpm.packages_added`, keyed by `name.arch`.
///
/// A row whose reason decides its disposition says so through
/// [`package_disposition`].
pub fn classify_packages(snap: &InspectionSnapshot) -> Vec<Classified<String>> {
    let rpm = match &snap.rpm {
        Some(r) => r,
        None => return Vec::new(),
    };

    let baseline_names: Option<Vec<String>> = snap
        .baseline
        .as_ref()
        .map(|b| b.packages.keys().cloned().collect());
    let baseline: Option<&[String]> = baseline_names.as_deref();

    // Build baseline_suppressed set for fast lookup
    let suppressed_set: HashSet<&str> = rpm
        .baseline_suppressed
        .as_ref()
        .map(|v| v.iter().map(|s| s.as_str()).collect())
        .unwrap_or_default();

    // Build config path set for @commandline auto-exclude check.
    let config_paths: HashSet<&str> = snap
        .config
        .as_ref()
        .map(|c| c.files.iter().map(|f| f.path.as_str()).collect())
        .unwrap_or_default();

    // Build package -> owned paths map from file_ownership.
    let ownership_map: HashMap<&str, &[String]> = rpm
        .file_ownership
        .iter()
        .map(|e| (e.package_name.as_str(), e.paths.as_slice()))
        .collect();

    let mut result: Vec<Classified<String>> = rpm
        .packages_added
        .iter()
        .map(|entry| {
            let canonical_id = format!("{}.{}", entry.name, entry.arch);

            if suppressed_set.contains(canonical_id.as_str()) {
                return Classified::single_host(
                    canonical_id,
                    TriageBucket::Baseline,
                    TriageReason::PackageBaselineMatch,
                );
            }

            let mut tag = classify_package(entry, baseline, &rpm.version_changes);

            if is_sensitive_path(&entry.name) {
                tag.annotations.push(TriageAnnotation::SensitivePath);
            }

            // Auto-exclude @commandline packages whose files are all config-captured.
            if entry.source_repo.eq_ignore_ascii_case("@commandline")
                && let Some(owned_paths) = ownership_map.get(entry.name.as_str())
                && !owned_paths.is_empty()
                && owned_paths
                    .iter()
                    .all(|p| p.starts_with("/etc/") && config_paths.contains(p.as_str()))
            {
                tag = TriageTag {
                    triage: Triage::SingleHost(TriageBucket::Site),
                    primary_reason: TriageReason::PackageConfigCaptured,
                    annotations: tag.annotations,
                };
            }

            Classified {
                key: canonical_id,
                tag,
            }
        })
        .collect();

    apply_anaconda_classification(&mut result, &rpm.packages_added, snap);

    result
}

fn classify_package(
    entry: &PackageEntry,
    baseline: Option<&[String]>,
    version_changes: &[VersionChange],
) -> TriageTag {
    // LocalInstall and NoRepo are always Investigate, regardless of baseline or repo.
    match entry.state {
        PackageState::LocalInstall => {
            return TriageTag {
                triage: Triage::SingleHost(TriageBucket::Investigate),
                primary_reason: TriageReason::PackageLocalInstall,
                annotations: Vec::new(),
            };
        }
        PackageState::NoRepo => {
            return TriageTag {
                triage: Triage::SingleHost(TriageBucket::Investigate),
                primary_reason: TriageReason::PackageNoRepoSource,
                annotations: Vec::new(),
            };
        }
        _ => {}
    }

    // Empty source_repo or @commandline means unknown provenance — always Investigate.
    if entry.source_repo.is_empty() || entry.source_repo.eq_ignore_ascii_case("@commandline") {
        return TriageTag {
            triage: Triage::SingleHost(TriageBucket::Investigate),
            primary_reason: TriageReason::PackageNoRepoSource,
            annotations: Vec::new(),
        };
    }

    // Modified packages: check version change direction.
    // Upgrades are normal maintenance (Site). Downgrades need investigation.
    if entry.state == PackageState::Modified {
        return match baseline {
            Some(_) => {
                let is_downgrade = version_changes.iter().any(|vc| {
                    vc.name == entry.name
                        && vc.arch == entry.arch
                        && vc.direction == VersionChangeDirection::Downgrade
                });
                if is_downgrade {
                    TriageTag {
                        triage: Triage::SingleHost(TriageBucket::Investigate),
                        primary_reason: TriageReason::PackageVersionChanged,
                        annotations: Vec::new(),
                    }
                } else {
                    TriageTag {
                        triage: Triage::SingleHost(TriageBucket::Site),
                        primary_reason: TriageReason::PackageVersionChanged,
                        annotations: Vec::new(),
                    }
                }
            }
            None => TriageTag {
                triage: Triage::SingleHost(TriageBucket::Investigate),
                primary_reason: TriageReason::PackageProvenanceUnavailable,
                annotations: Vec::new(),
            },
        };
    }

    // Classify based on baseline availability and membership (Added/BaseImageOnly only).
    match baseline {
        Some(names)
            if names.iter().any(|n| {
                let entry_key = format!("{}.{}", entry.name, entry.arch);
                n == &entry_key
            }) =>
        {
            // In baseline with known repo — expected package, Baseline.
            TriageTag {
                triage: Triage::SingleHost(TriageBucket::Baseline),
                primary_reason: TriageReason::PackageBaselineMatch,
                annotations: Vec::new(),
            }
        }
        Some(_) => {
            // Not in baseline but has a known repo — user-added, Site.
            TriageTag {
                triage: Triage::SingleHost(TriageBucket::Site),
                primary_reason: TriageReason::PackageUserAdded,
                annotations: Vec::new(),
            }
        }
        None => {
            // No baseline available — can't determine provenance, Investigate.
            TriageTag {
                triage: Triage::SingleHost(TriageBucket::Investigate),
                primary_reason: TriageReason::PackageProvenanceUnavailable,
                annotations: Vec::new(),
            }
        }
    }
}

/// Classify `config.files`, keyed by path.
///
/// An aggregate's config section holds one row per variant, so a path can
/// key more than one row.
pub fn classify_configs(snap: &InspectionSnapshot) -> Vec<Classified<String>> {
    let config = match &snap.config {
        Some(c) => c,
        None => return Vec::new(),
    };

    let mut configs: Vec<Classified<String>> = config
        .files
        .iter()
        .map(|entry| {
            let (bucket, reason) = match entry.kind {
                ConfigFileKind::RpmOwnedDefault => {
                    (TriageBucket::Baseline, TriageReason::ConfigDefault)
                }
                ConfigFileKind::BaselineMatch => {
                    (TriageBucket::Baseline, TriageReason::ConfigBaselineMatch)
                }
                ConfigFileKind::Unowned => (TriageBucket::Site, TriageReason::ConfigUnowned),
                ConfigFileKind::RpmOwnedModified => {
                    (TriageBucket::Site, TriageReason::ConfigModified)
                }
                ConfigFileKind::Orphaned => (TriageBucket::Site, TriageReason::ConfigOrphaned),
            };

            let mut annotations = Vec::new();
            // Sensitive path annotation: add to items in sensitive directories.
            // OS-default files in sensitive directories are NOT annotated —
            // they are stock package contents, not meaningful user customizations.
            if is_sensitive_path(&entry.path) && !is_os_default_sensitive(&entry.path) {
                annotations.push(TriageAnnotation::SensitivePath);
            }

            Classified::annotated(entry.path.clone(), bucket, reason, annotations)
        })
        .collect();

    // Surface unresolved redaction hints as needs-investigation on matching
    // config files. Applies to PartiallyRedacted and SensitiveRetained.
    if let Some(
        RedactionState::PartiallyRedacted {
            ref unresolved_hints,
            ..
        }
        | RedactionState::SensitiveRetained {
            ref unresolved_hints,
            ..
        },
    ) = snap.redaction_state
    {
        for hint in unresolved_hints {
            if let Some(cfg) = configs.iter_mut().find(|c| c.key == hint.path) {
                cfg.tag = TriageTag {
                    triage: Triage::SingleHost(TriageBucket::Investigate),
                    primary_reason: TriageReason::UnresolvedRedactionHint,
                    annotations: cfg.tag.annotations.clone(),
                };
            }
        }
    }

    configs
}

/// Classify service state changes, keyed by unit name, and drop-ins,
/// keyed by path.
///
/// All known services classify as Site (baseline data for non-package
/// items does not exist yet). Services without an owning package
/// classify as Investigate.
pub fn classify_services(
    snap: &InspectionSnapshot,
) -> (Vec<Classified<UnitName>>, Vec<Classified<String>>) {
    let services = match &snap.units {
        Some(s) => s,
        None => return (Vec::new(), Vec::new()),
    };
    let states = services
        .state_changes
        .iter()
        .map(|change| Classified {
            key: change.unit().name().clone(),
            tag: classify_service(change),
        })
        .collect();
    let dropins = services
        .drop_ins
        .iter()
        .map(|dropin| {
            Classified::single_host(
                dropin.path.clone(),
                TriageBucket::Site,
                TriageReason::ServiceDropInPresent,
            )
        })
        .collect();
    (states, dropins)
}

fn classify_service(change: &UnitStateChange) -> TriageTag {
    if change.unit().owning_package().is_none() {
        return tag(
            TriageBucket::Investigate,
            TriageReason::ServiceUnknownOrigin,
            vec![],
        );
    }
    tag(
        TriageBucket::Site,
        TriageReason::ServiceNonDefaultState,
        vec![],
    )
}

/// Classify quadlet units, keyed by path, and flatpak apps, keyed by app
/// id.
///
/// Quadlets are always Site (user-deployed container workloads).
/// Flatpaks with complete provenance (non-empty remote and branch) are Site
/// with a FirstBootProvisioned annotation. Flatpaks missing remote or branch
/// are Investigate with FlatpakIncompleteProvenance.
pub fn classify_containers(
    snap: &InspectionSnapshot,
) -> (Vec<Classified<String>>, Vec<Classified<String>>) {
    let containers = match &snap.containers {
        Some(c) => c,
        None => return (Vec::new(), Vec::new()),
    };

    let quadlets = containers
        .quadlet_units
        .iter()
        .map(|unit| {
            Classified::single_host(
                unit.path.clone(),
                TriageBucket::Site,
                TriageReason::QuadletUserDeployed,
            )
        })
        .collect();

    let flatpaks = containers
        .flatpak_apps
        .iter()
        .map(|app| {
            if app.remote.is_empty() || app.branch.is_empty() {
                Classified::single_host(
                    app.app_id.clone(),
                    TriageBucket::Investigate,
                    TriageReason::FlatpakIncompleteProvenance,
                )
            } else {
                Classified::annotated(
                    app.app_id.clone(),
                    TriageBucket::Site,
                    TriageReason::FlatpakProvisionedOnFirstBoot,
                    vec![TriageAnnotation::FirstBootProvisioned],
                )
            }
        })
        .collect();

    (quadlets, flatpaks)
}

/// The custom tuned profiles: `config.files` entries with category
/// `Tuned` (§ 3.6). The walker owns `/etc/tuned/` and the export decides
/// each file there. Re-deriving the list from a second collector would be
/// a second answer to the same question.
pub fn tuned_custom_profiles(snap: &InspectionSnapshot) -> Vec<String> {
    snap.config
        .as_ref()
        .map(|config| {
            config
                .files
                .iter()
                .filter(|f| f.category == ConfigCategory::Tuned)
                .map(|f| f.path.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Classify the tuned profile selection, keyed by the active profile.
///
/// At most one row per host, bundling the active profile and any custom
/// profile files. Returns empty if tuned is not active (empty
/// `tuned_active` field).
///
/// Classification rules:
/// - Non-default profile or custom profiles present → **Site**
/// - Tuned active but package missing from RPM list → **Investigate** +
///   `RequiresProjectedPackage { name: "tuned" }` annotation
/// - Default profile with no custom profiles → **Site** (baseline deferred)
pub fn classify_tuned(snap: &InspectionSnapshot) -> Vec<Classified<String>> {
    let kernel_boot = match &snap.kernel_boot {
        Some(kb) => kb,
        None => return Vec::new(),
    };

    let active = &kernel_boot.tuned_active;
    if active.is_empty() {
        return Vec::new();
    }

    let has_custom_profiles = !tuned_custom_profiles(snap).is_empty();

    // Check whether the tuned RPM is installed.
    let tuned_pkg_installed = snap
        .rpm
        .as_ref()
        .map(|rpm| rpm.packages_added.iter().any(|p| p.name == "tuned"))
        .unwrap_or(false);

    let (reason, bucket, annotations) = if !tuned_pkg_installed {
        // Tuned service active but package not in the RPM list — unusual state.
        (
            TriageReason::TunedUnusualState,
            TriageBucket::Investigate,
            vec![TriageAnnotation::RequiresProjectedPackage {
                name: "tuned".to_string(),
            }],
        )
    } else if has_custom_profiles {
        (TriageReason::TunedCustomProfile, TriageBucket::Site, vec![])
    } else if active != "virtual-guest" && active != "balanced" {
        // Non-default profile.
        (
            TriageReason::TunedNonDefaultProfile,
            TriageBucket::Site,
            vec![],
        )
    } else {
        // Default profile, no custom profiles — Site until baseline comparison
        // is implemented.
        (
            TriageReason::TunedNonDefaultProfile,
            TriageBucket::Site,
            vec![],
        )
    };

    vec![Classified::annotated(
        active.clone(),
        bucket,
        reason,
        annotations,
    )]
}
