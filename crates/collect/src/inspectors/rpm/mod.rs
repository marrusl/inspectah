use inspectah_core::types::Disposition;
pub mod classifier;
pub mod dnf_metadata;
pub mod dnf_vars;
pub mod modules;
pub mod parser;
pub mod repoless;
pub mod repos;
mod rich_dep;
pub mod source_repos;

use dnf_metadata::{LocalDnf, Refresh};

use crate::inspectors::config::ghost;
use inspectah_core::traits::executor::Executor;
use inspectah_core::traits::inspector::{
    InspectionContext, Inspector, InspectorError, InspectorOutput,
};
use inspectah_core::traits::progress::ProgressSink;
use inspectah_core::types::completeness::{InspectorId, SectionData, SourceSystemKind};
use inspectah_core::types::rpm::{
    DnfMetadataQuery, FileOwnershipEntry, GroupMembership, InstalledGroup, PackageEntry,
    PackageState, RpmSection,
};
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::warnings::Warning;
use rich_dep::{Atom, Constraint, DepExpr, Providers, SupplementTriggers};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// RPM query format string for NEVRA parsing.
const RPM_QA_FORMAT: &str = "%{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}";

/// RPM query format for file ownership — sentinel format.
///
/// `%{NAME}` is a scalar tag and cannot be inside `[...]` alongside
/// array tags (`%{FILENAMES}`). RPM requires all tags inside brackets
/// to be arrays of the same length, so mixing scalar + array produces
/// `error: incorrect format: array iterator used with different sized arrays`.
///
/// The sentinel format puts `%{NAME}` outside brackets as a `@@`-prefixed
/// header line, with `%{FILENAMES}` iterated inside brackets below it:
///
/// ```text
/// @@tzdata
/// /usr/share/doc/tzdata
/// /usr/share/doc/tzdata/NEWS
/// @@setup
/// /etc/bashrc
/// /etc/profile
/// ```
const RPM_FILE_OWNERSHIP_FORMAT: &str = "@@%{NAME}\\n[%{FILENAMES}\\n]";

/// Where `rpm.ghost_paths` keeps `%ghost` paths from (spec § 6.2): the
/// trees the export carries directories into.
const GHOST_PATH_PREFIXES: &[&str] = &["/etc/", "/opt/", "/usr/local/"];

/// The degraded reason when the file-flags query fails.
const GHOST_PATHS_QUERY_FAILED: &str = "rpm file-flags query failed, so %ghost paths under /etc, /opt and /usr/local were not recorded";

/// The degraded reason when the file-flags query's output is not its
/// record format.
const GHOST_PATHS_QUERY_UNREADABLE: &str = "rpm file-flags query output could not be read, so \
     %ghost paths under /etc, /opt and /usr/local were not recorded";

/// The exit code `rpm -Va` gives when it reports at least one file that
/// does not verify.
const RPM_VA_DISCREPANCY_EXIT: i32 = 1;

struct SupplementaryData {
    repo_files: Vec<inspectah_core::types::rpm::RepoFile>,
    gpg_keys: Vec<inspectah_core::types::rpm::RepoFile>,
    module_streams: Vec<inspectah_core::types::rpm::EnabledModuleStream>,
    version_locks: Vec<inspectah_core::types::rpm::VersionLockEntry>,
    /// `rpm -Va`'s report of modified files. `None` when it failed, or
    /// did not run on this host, so a step that needs "unmodified" can tell
    /// it from a clean verify.
    rpm_va: Option<Vec<inspectah_core::types::rpm::RpmVaEntry>>,
    /// One per key a repo file names that could not be collected.
    gpg_key_warnings: Vec<Warning>,
    /// A degraded reason per repo file or key file the read gate refused,
    /// each once.
    left_out: std::collections::BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct LeafClassification {
    leaf_packages: Option<Vec<String>>,
    auto_packages: Option<Vec<String>>,
    leaf_dep_tree: serde_json::Value,
    dep_closures: Option<BTreeMap<String, Vec<String>>>,
    dep_alternatives: Option<BTreeMap<String, Vec<String>>>,
    unresolved_requirements: Option<Vec<String>>,
}

impl LeafClassification {
    fn authoritative(
        leaf_packages: Vec<String>,
        auto_packages: Vec<String>,
        leaf_dep_tree: serde_json::Value,
        dep_closures: BTreeMap<String, Vec<String>>,
        dep_alternatives: BTreeMap<String, Vec<String>>,
        unresolved_requirements: Vec<String>,
    ) -> Self {
        Self {
            leaf_packages: Some(leaf_packages),
            auto_packages: Some(auto_packages),
            leaf_dep_tree,
            dep_closures: Some(dep_closures),
            dep_alternatives: Some(dep_alternatives),
            unresolved_requirements: Some(unresolved_requirements),
        }
    }

    fn unavailable() -> Self {
        Self {
            leaf_packages: None,
            auto_packages: None,
            leaf_dep_tree: empty_leaf_dep_tree(),
            dep_closures: None,
            dep_alternatives: None,
            unresolved_requirements: None,
        }
    }
}

fn empty_leaf_dep_tree() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

fn canonical_package_id(pkg: &PackageEntry) -> String {
    format!("{}.{}", pkg.name, pkg.arch)
}

pub struct RpmInspector;

impl RpmInspector {
    pub fn new() -> Self {
        Self
    }

    /// Query all installed packages via `rpm -qa --queryformat`. A failed
    /// query with stderr fails with that text (the rpm database guard's
    /// "not run" refusal among them), not a claim that rpm listed nothing.
    fn query_packages(&self, exec: &dyn Executor) -> Result<Vec<PackageEntry>, InspectorError> {
        let format_arg = format!("{}\n", RPM_QA_FORMAT);
        let result = exec.run("rpm", &["-qa", "--queryformat", &format_arg]);
        let stderr = result.stderr.trim();
        if !result.success() && !stderr.is_empty() {
            return Err(InspectorError::Failed {
                reason: format!("rpm -qa: {stderr}"),
            });
        }
        let packages = if result.success() {
            parser::parse_rpm_qa(&result.stdout)
        } else {
            Vec::new()
        };
        if packages.is_empty() {
            return Err(InspectorError::Failed {
                reason: "rpm -qa returned no packages".into(),
            });
        }
        Ok(packages)
    }

    /// Build baseline lookup from extracted baseline data.
    ///
    /// Converts `BaselinePackageEntry` (core types) to the classifier's
    /// `PackageEntry` format, keyed by `name.arch` for O(1) lookup.
    ///
    /// When `baseline` is `None`, returns an empty HashMap (all packages
    /// classified as Added — preserves Phase 1 behavior).
    fn build_baseline(
        &self,
        baseline: Option<&inspectah_core::baseline::BaselineData>,
    ) -> HashMap<String, PackageEntry> {
        let baseline = match baseline {
            Some(b) => b,
            None => return HashMap::new(),
        };

        baseline
            .packages
            .values()
            .map(|bp| {
                let key = format!("{}.{}", bp.name, bp.arch);
                let pkg = PackageEntry {
                    name: bp.name.clone(),
                    epoch: bp.epoch.clone().unwrap_or_default(),
                    version: bp.version.clone(),
                    release: bp.release.clone(),
                    arch: bp.arch.clone(),
                    state: PackageState::BaseImageOnly,
                    // Not on the host, so nothing to decide: reports count
                    // these and read their names.
                    disposition: Disposition::informational(),
                    ..Default::default()
                };
                (key, pkg)
            })
            .collect()
    }

    /// The `%ghost` paths under [`GHOST_PATH_PREFIXES`], from one run of
    /// the file-flags query the config inspector also runs. A failed or
    /// unreadable answer gives an empty set and the degraded reason.
    fn query_ghost_paths(&self, exec: &dyn Executor) -> Result<BTreeSet<String>, String> {
        let result = exec.run(
            "rpm",
            &["-qa", "--queryformat", ghost::RPM_FILE_FLAGS_FORMAT],
        );
        if !result.success() {
            return Err(GHOST_PATHS_QUERY_FAILED.to_string());
        }
        ghost::ghost_paths_under(&result.stdout, GHOST_PATH_PREFIXES)
            .map_err(|error| format!("{GHOST_PATHS_QUERY_UNREADABLE} ({error})"))
    }

    /// Query file ownership for all installed packages.
    ///
    /// Runs `rpm -qa --queryformat '@@%{NAME}\n[%{FILENAMES}\n]'` which
    /// produces a sentinel format: each package starts with a `@@name`
    /// header line, followed by its file paths (one per line). Groups
    /// results by package name into `FileOwnershipEntry` structs.
    ///
    /// Returns `None` when the query fails, so the dependency tree can tell
    /// "no file is owned" from "ownership is unknown".
    fn query_file_ownership(&self, exec: &dyn Executor) -> Option<Vec<FileOwnershipEntry>> {
        let result = exec.run("rpm", &["-qa", "--queryformat", RPM_FILE_OWNERSHIP_FORMAT]);
        if !result.success() {
            return None;
        }

        let mut pkg_map: HashMap<String, Vec<String>> = HashMap::new();
        let mut current_package: Option<String> = None;
        for line in result.stdout.lines() {
            if let Some(name) = line.strip_prefix("@@") {
                current_package = Some(name.to_string());
            } else if !line.is_empty()
                && let Some(ref pkg) = current_package
            {
                pkg_map
                    .entry(pkg.clone())
                    .or_default()
                    .push(line.to_string());
            }
        }

        Some(
            pkg_map
                .into_iter()
                .map(|(package_name, paths)| FileOwnershipEntry {
                    package_name,
                    paths,
                })
                .collect(),
        )
    }

    fn collect_supplementary(
        &self,
        exec: &dyn Executor,
        source: &SourceSystem,
        file_ownership: &[FileOwnershipEntry],
    ) -> SupplementaryData {
        let mut left_out = Vec::new();
        let repo_files = repos::collect_repo_files(exec, &mut left_out);

        let vars = dnf_vars::DnfVars::from_host(exec);
        let mut gpg_keys = Vec::new();
        // Keyed by repo file, so the three sections of one `epel.repo`
        // naming the same key give one warning. The warning is conditional
        // rather than gated on an enabled section: a repo disabled on the
        // host can still be enabled in the image.
        let mut unread = std::collections::BTreeSet::new();
        for repo in &repo_files {
            let scan = repos::extract_gpg_keys(&repo.content, exec, &vars);
            left_out.extend(scan.left_out);
            gpg_keys.extend(scan.keys);
            unread.extend(scan.unread.into_iter().map(|u| (repo.path.clone(), u)));
        }
        let gpg_keys = repos::record_each_key_once(gpg_keys);
        let gpg_key_warnings = unread
            .into_iter()
            .map(|(repo_path, u)| Warning {
                inspector: "rpm".into(),
                // The reference and the path in the reason were named
                // with their credentials replaced when they were recorded.
                message: format!(
                    "GPG key {} named in {repo_path} was not collected: {}. \
                     If the image enables a repo from that file, dnf cannot \
                     verify its packages. To fix it, {}.",
                    u.reference.escape_debug(),
                    u.reason,
                    u.reason.remedy()
                ),
                ..Default::default()
            })
            .collect();

        let module_streams = modules::parse_module_streams(exec);
        let version_locks = modules::parse_version_locks(exec);

        // `rpm -Va` exits 0 when every file verifies and 1 when it reports
        // a modified one, so a report is output with exit 0 or 1. A
        // non-zero exit with nothing reported is failure, and so is any
        // other exit code: a signal kill (-1 from the executor) can leave
        // a partial report, which would read a modified file as clean. A
        // run that stops partway yet exits 1 cannot be told apart from a
        // full report.
        let rpm_va = if matches!(source, SourceSystem::PackageBased { .. }) {
            let va_result = exec.run("rpm", &["-Va"]);
            match (va_result.exit_code, va_result.stdout.is_empty()) {
                (0, true) => Some(Vec::new()),
                (0 | RPM_VA_DISCREPANCY_EXIT, false) => {
                    Some(modules::parse_rpm_va(&va_result.stdout, file_ownership))
                }
                _ => None,
            }
        } else {
            None
        };

        SupplementaryData {
            repo_files,
            gpg_keys,
            module_streams,
            version_locks,
            rpm_va,
            gpg_key_warnings,
            left_out: left_out.into_iter().collect(),
        }
    }
}

impl Default for RpmInspector {
    fn default() -> Self {
        Self::new()
    }
}

impl Inspector for RpmInspector {
    fn id(&self) -> InspectorId {
        InspectorId::Rpm
    }

    fn applicable_to(&self) -> &[SourceSystemKind] {
        &[
            SourceSystemKind::PackageBased,
            SourceSystemKind::RpmOstree,
            SourceSystemKind::Bootc,
        ]
    }

    fn inspect(
        &self,
        ctx: &InspectionContext<'_>,
        progress: &dyn ProgressSink,
    ) -> Result<InspectorOutput, InspectorError> {
        use inspectah_core::types::progress::{MetricKind, ProgressEvent, StepId, StepOutcome};

        let exec = ctx.executor;
        let inspector_id = InspectorId::Rpm;
        // How every dnf call below keeps off the network (`dnf_metadata`).
        let dnf = dnf_metadata::LocalDnf::detect(exec);

        // 1. Query packages
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::QueryingPackages,
        });
        let host_packages = self.query_packages(exec)?;
        progress.emit(ProgressEvent::Metric {
            inspector: inspector_id,
            kind: MetricKind::PackagesFound,
            value: host_packages.len(),
        });
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::QueryingPackages,
            outcome: StepOutcome::Complete,
        });

        // 2. Build baseline and classify
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::ClassifyingPackages,
        });
        let baseline = self.build_baseline(ctx.baseline_data);
        let classification = classifier::classify_packages(&host_packages, &baseline);
        let version_changes = classification.version_changes;

        // 3. All classified host packages go to packages_added
        // (BaseImageOnly is no longer assigned to host packages by the classifier)
        let mut packages_added = classification.packages;

        // 3a. Build base_image_only from baseline entries not found on host
        let host_keys: std::collections::HashSet<String> = packages_added
            .iter()
            .map(|p| format!("{}.{}", p.name, p.arch))
            .collect();
        let base_image_only: Vec<PackageEntry> = match ctx.baseline_data {
            Some(bl) => bl
                .packages
                .iter()
                .filter(|(key, _)| !host_keys.contains(key.as_str()))
                .map(|(_, bp)| PackageEntry {
                    name: bp.name.clone(),
                    epoch: bp.epoch.clone().unwrap_or_default(),
                    version: bp.version.clone(),
                    release: bp.release.clone(),
                    arch: bp.arch.clone(),
                    state: PackageState::BaseImageOnly,
                    // Not on the host, so nothing to decide: reports count
                    // these and read their names.
                    disposition: Disposition::informational(),
                    ..Default::default()
                })
                .collect(),
            None => Vec::new(),
        };
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::ClassifyingPackages,
            outcome: StepOutcome::Complete,
        });

        // 3b. Compute baseline_suppressed from ALL packages_added BEFORE
        // filtering. This runs at the inspector level so it covers every
        // package (leaf + auto), and survives degraded leaf classification.
        let baseline_suppressed: Option<Vec<String>> = ctx.baseline_data.map(|bl| {
            let mut suppressed: Vec<String> = packages_added
                .iter()
                .map(canonical_package_id)
                .filter(|id| bl.packages.contains_key(id))
                .collect();
            suppressed.sort();
            suppressed
        });

        // 3c. Build baseline_name_set and filter packages_added to the delta.
        // Base-image packages come from known repos and their dep trees are
        // resolved implicitly by DNF's --recursive --installed flag — querying
        // them explicitly is pure waste (500 dnf invocations vs ~50).
        let baseline_name_set: HashSet<String> = ctx
            .baseline_data
            .map(|b| b.packages.keys().cloned().collect())
            .unwrap_or_default();
        if !baseline_name_set.is_empty() {
            packages_added.retain(|p| !baseline_name_set.contains(&canonical_package_id(p)));
        }
        // 3d. Source repo attribution per added package (delta only).
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::ResolvingSourceRepos,
        });
        let source_repo_warning = if packages_added.is_empty() {
            None
        } else {
            source_repos::populate_source_repos(exec, dnf, &mut packages_added)
        };
        let repo_count = packages_added
            .iter()
            .map(|p| &p.source_repo)
            .filter(|r| !r.is_empty())
            .collect::<std::collections::HashSet<_>>()
            .len();
        progress.emit(ProgressEvent::Metric {
            inspector: inspector_id,
            kind: MetricKind::ReposMapped,
            value: repo_count,
        });
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::ResolvingSourceRepos,
            outcome: StepOutcome::Complete,
        });

        // 3e. Query file ownership for Wave 2 inspectors (sentinel format).
        //     Runs before the dependency tree, which resolves file-path
        //     requirements (`/usr/bin/perl`) to their owners from it.
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::MappingFileOwnership,
        });
        let file_ownership = self.query_file_ownership(exec);
        let ghost_paths = self.query_ghost_paths(exec);
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::MappingFileOwnership,
            outcome: StepOutcome::Complete,
        });

        // 4. Classify leaf vs auto packages (delta only — subtract baseline
        //    so dep trees only count genuinely new packages).
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::ResolvingDepTree,
        });
        let leaf_classification = classify_leaf_auto(
            exec,
            dnf,
            &packages_added,
            &baseline_name_set,
            file_ownership.as_deref(),
        );
        let file_ownership = file_ownership.unwrap_or_default();
        let dep_tree_outcome = if leaf_classification.leaf_packages.is_none() {
            StepOutcome::Degraded {
                reason: "dependency classification unavailable".into(),
            }
        } else {
            StepOutcome::Complete
        };
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::ResolvingDepTree,
            outcome: dep_tree_outcome,
        });

        // 4a. Build the repository metadata cache once, under its own
        //     budget, before the repo files are captured: on a registered
        //     host `makecache` loads the subscription-manager plugin, which
        //     regenerates `redhat.repo`, so the captured file is the one
        //     the metadata queries read (`dnf_metadata`).
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::RefreshingRepoMetadata,
        });
        let (refresh, refresh_warning) = dnf_metadata::refresh(exec);
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::RefreshingRepoMetadata,
            outcome: match refresh {
                Refresh::Finished => StepOutcome::Complete,
                Refresh::DidNotFinish => StepOutcome::Degraded {
                    reason: "dnf makecache did not finish; package groups are unknown".into(),
                },
            },
        });

        // 5. Collect supplementary data
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::VerifyingIntegrity,
        });
        let supp = self.collect_supplementary(exec, ctx.source_system, &file_ownership);
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::VerifyingIntegrity,
            outcome: StepOutcome::Complete,
        });

        // 6. Keys the base image already ships stay out of the export. This
        //    needs the baseline, file ownership and `rpm -Va`; without a
        //    baseline, or on a host `rpm -Va` does not run on or failed on,
        //    every key is carried, which is the safe answer: a missing key
        //    fails the build, a redundant copy does not.
        //    The same evidence marks a repo file the base image ships its
        //    own copy of, which the route-loss decision reads; on a host
        //    where `rpm -Va` failed, no file is marked.
        let mut gpg_keys = supp.gpg_keys;
        let mut repo_files = supp.repo_files;
        if let Some(baseline) = ctx.baseline_data
            && let Some(rpm_va) = &supp.rpm_va
        {
            let base_packages: HashSet<&str> = baseline
                .packages
                .values()
                .map(|p| p.name.as_str())
                .collect();
            repos::leave_out_keys_the_base_ships(
                &mut gpg_keys,
                &file_ownership,
                rpm_va,
                &base_packages,
            );
            repos::mark_repo_files_the_base_ships(
                &mut repo_files,
                &file_ownership,
                rpm_va,
                &base_packages,
            );
        }

        // 7. Build baseline_package_names for downstream consumers
        let baseline_package_names = ctx.baseline_data.map(|b| {
            let mut names: Vec<String> = b
                .packages
                .values()
                .map(|pkg| pkg.name.clone())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            names.sort();
            names
        });

        // 8. Collect installed dnf groups from the metadata step 4a
        //    refreshed (`dnf_metadata`).
        let (mut installed_groups, group_warnings) = collect_installed_groups(exec, refresh);

        // 8a. Split each group's definition by what the host has: its
        //     mandatory and default members installed (`members`) and, for
        //     a verified definition, not (`missing`, which `dnf group
        //     install` would add), and its optional members installed.
        if let Some(ref mut groups) = installed_groups {
            let installed_names: HashSet<&str> =
                host_packages.iter().map(|p| p.name.as_str()).collect();
            for group in groups.iter_mut() {
                let (members, absent): (Vec<String>, Vec<String>) =
                    std::mem::take(&mut group.members)
                        .into_iter()
                        .partition(|name| installed_names.contains(name.as_str()));
                group.members = members;
                if let GroupMembership::Verified { missing } = &mut group.membership {
                    *missing = absent;
                }
                group
                    .optional_installed
                    .retain(|name| installed_names.contains(name.as_str()));
            }
        }

        // 9. Build warnings
        let mut warnings = Vec::new();
        if file_ownership.is_empty() {
            warnings.push(Warning {
                inspector: "rpm".into(),
                message: "rpm file ownership query returned no data, so \
                          RPM-owned file detection is unavailable for Wave 2 inspectors"
                    .into(),
                ..Default::default()
            });
        }

        // A package-mode host where `rpm -Va` failed: the config section
        // sees no modified RPM-owned file, so say what may be missing.
        if matches!(ctx.source_system, SourceSystem::PackageBased { .. }) && supp.rpm_va.is_none() {
            warnings.push(inspectah_core::types::rpm::rpm_va_failed_warning());
        }
        warnings.extend(supp.gpg_key_warnings);
        warnings.extend(source_repo_warning);
        warnings.extend(refresh_warning);
        warnings.extend(group_warnings);
        let mut left_out = supp.left_out;
        let ghost_paths = ghost_paths.unwrap_or_else(|reason| {
            left_out.insert(reason);
            BTreeSet::new()
        });

        // 9a. Normalize source_repo short names to full repo IDs so
        //     package tables and config trees use the same identifier.
        source_repos::normalize_source_repos(&mut packages_added, &repo_files);

        // 10. Build RpmSection
        let section = RpmSection {
            packages_added,
            base_image_only,
            version_changes,
            rpm_va_complete: supp.rpm_va.is_some(),
            rpm_va: supp.rpm_va.unwrap_or_default(),
            repo_files,
            gpg_keys,
            module_streams: supp.module_streams,
            version_locks: supp.version_locks,
            file_ownership,
            baseline_package_names,
            leaf_packages: leaf_classification.leaf_packages,
            auto_packages: leaf_classification.auto_packages,
            leaf_dep_tree: leaf_classification.leaf_dep_tree,
            dep_closures: leaf_classification.dep_closures,
            dep_alternatives: leaf_classification.dep_alternatives,
            unresolved_requirements: leaf_classification.unresolved_requirements,
            baseline_suppressed,
            installed_groups,
            metadata_refresh: refresh,
            ghost_paths,
            ..Default::default()
        };

        for file in section.repo_files.iter().chain(&section.gpg_keys) {
            ctx.ownership.record_content(exec, &file.path, &file.path);
        }

        let output = InspectorOutput {
            section: SectionData::Rpm(section),
            warnings,
            redaction_hints: Vec::new(),
        };
        if left_out.is_empty() {
            Ok(output)
        } else {
            // A refused repo or key file has no row: the section is
            // partial, and says which files it left out.
            Err(InspectorError::Degraded {
                partial: Box::new(output),
                reason: left_out.into_iter().collect::<Vec<_>>().join("; "),
            })
        }
    }
}

/// Query `dnf repoquery --userinstalled` to get canonical `name.arch`
/// identities for explicitly installed packages. Returns `None` if dnf is
/// unavailable (non-zero exit).
fn query_user_installed(exec: &dyn Executor, dnf: LocalDnf) -> Option<HashSet<String>> {
    let result = exec.run(
        "dnf",
        &dnf.rpmdb_only(&[
            "repoquery",
            "--userinstalled",
            "--queryformat",
            "%{name}.%{arch}\n",
        ]),
    );
    if !result.success() {
        return None;
    }
    let names: HashSet<String> = result
        .stdout
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    Some(names)
}

/// The host's installed package groups, read cache-only after
/// [`dnf_metadata::refresh`], with a warning for each query that failed.
///
/// A failed `dnf group list` gives `None` (unknown), never an empty list.
/// A failed `dnf group info` keeps every listed group, unverified.
fn collect_installed_groups(
    exec: &dyn Executor,
    refresh: Refresh,
) -> (Option<Vec<InstalledGroup>>, Vec<Warning>) {
    let result = match dnf_metadata::query(
        refresh,
        exec,
        DnfMetadataQuery::GroupList,
        &["LC_ALL=C"],
        &["group", "list", "--installed"],
    ) {
        Ok(result) => result,
        Err(warning) => return (None, vec![warning]),
    };
    let group_names = parse_installed_group_names(&result.stdout);
    if group_names.is_empty() {
        return (Some(Vec::new()), Vec::new());
    }

    // Batch all group names into one `dnf group info` call. Every listed
    // group is kept; only one whose block parsed completely is verified.
    let mut args: Vec<&str> = vec!["group", "info"];
    args.extend(group_names.iter().map(|s| s.as_str()));
    let (mut described, info_warning) = match dnf_metadata::query(
        refresh,
        exec,
        DnfMetadataQuery::GroupInfo,
        &["LC_ALL=C"],
        &args,
    ) {
        Ok(info) => (parse_batched_group_info(&info.stdout), None),
        Err(warning) => (BTreeMap::new(), Some(warning)),
    };

    let groups = group_names
        .into_iter()
        .map(|name| match described.remove(&name) {
            Some(ParsedGroup { packages, complete }) => InstalledGroup {
                name,
                members: packages.required,
                optional_installed: packages.optional,
                membership: if complete {
                    GroupMembership::Verified {
                        missing: Vec::new(),
                    }
                } else {
                    GroupMembership::Unverified
                },
            },
            None => InstalledGroup {
                name,
                ..Default::default()
            },
        })
        .collect();

    (Some(groups), info_warning.into_iter().collect())
}

/// The header dnf 4 prints above installed environments. An environment
/// is a set of groups, not a group: its names are skipped, so none is
/// recorded as a group or passed to `dnf group info`.
const INSTALLED_ENVIRONMENTS_HEADER: &str = "Installed Environment Groups:";

/// The group names under the `Installed ...` headers of
/// `dnf group list --installed` (`Installed Groups:`, `Installed Language
/// Groups:`), leaving out the `Installed Environment Groups:` section and
/// any `Available ...` one. dnf 4 indents each name; a line that is not
/// indented and is no header (a subscription or metadata notice) is read
/// as no name.
fn parse_installed_group_names(stdout: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_groups = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("Installed") || trimmed.starts_with("Available") {
            in_groups =
                trimmed.starts_with("Installed") && trimmed != INSTALLED_ENVIRONMENTS_HEADER;
            continue;
        }
        if in_groups && line.starts_with(char::is_whitespace) {
            names.push(trimmed.to_string());
        }
    }
    names
}

/// One group's package lists from `dnf group info`.
#[derive(Debug, Default, PartialEq)]
struct GroupPackages {
    /// Mandatory and default packages: what `dnf group install` installs.
    required: Vec<String>,
    /// Optional packages, which `dnf group install` leaves out.
    optional: Vec<String>,
}

/// One group's `dnf group info` block as parsed: its package lists, and
/// whether every line of them was read.
#[derive(Debug, Default, PartialEq)]
struct ParsedGroup {
    packages: GroupPackages,
    /// No line inside a package list was one the parser does not read,
    /// and no package list was one it does not know.
    complete: bool,
}

/// The package list a `dnf group info` line belongs to.
#[derive(Clone, Copy, PartialEq)]
enum GroupSection {
    Required,
    Optional,
    /// Conditional packages: not read. A conditional package is installed
    /// with the group only when the package it names is, which this does
    /// not model.
    Conditional,
    /// Outside any package list: after a metadata field or a blank line.
    Other,
}

/// The fields dnf 4 prints before a group's package lists, in
/// `display_pkgs_in_groups` (4.7 and 4.20 alike): the `Group` header,
/// which [`parse_batched_group_info`] splits blocks on, `Group-Id` with
/// `--verbose`, `Description`, and `Language` for a language group.
const GROUP_INFO_FIELDS: [&str; 4] = ["Group:", "Group-Id:", "Description:", "Language:"];

/// Whether `word` reads as one package name: an alphanumeric first
/// character, then letters, digits and `._+-` only. Anything else inside a
/// package list (a marker, a second word) is a line the parser does not
/// read.
fn is_package_name(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// Read one group's `dnf group info` block. It is complete only when
/// every non-blank line is a field dnf 4 prints ([`GROUP_INFO_FIELDS`]), a
/// known package list header, or one package name inside a list. A blank
/// line ends a list: dnf 4 prints none inside one, so a package name after
/// it belongs to no list the parser knows, and leaves the block
/// incomplete rather than being dropped.
fn parse_group_info_packages(stdout: &str) -> ParsedGroup {
    let mut parsed = ParsedGroup {
        complete: true,
        ..Default::default()
    };
    let packages = &mut parsed.packages;
    let mut section = GroupSection::Other;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            section = GroupSection::Other;
            continue;
        }
        let header = match trimmed {
            "Mandatory Packages:" | "Default Packages:" => Some(GroupSection::Required),
            "Optional Packages:" => Some(GroupSection::Optional),
            "Conditional Packages:" => Some(GroupSection::Conditional),
            _ if GROUP_INFO_FIELDS.iter().any(|f| trimmed.starts_with(f)) => {
                Some(GroupSection::Other)
            }
            _ => None,
        };
        if let Some(next) = header {
            section = next;
            continue;
        }
        let list = match section {
            GroupSection::Required => Some(&mut packages.required),
            GroupSection::Optional => Some(&mut packages.optional),
            GroupSection::Conditional => None,
            // A line that is neither a field, a header nor inside a list.
            GroupSection::Other => {
                parsed.complete = false;
                continue;
            }
        };
        if !is_package_name(trimmed) {
            parsed.complete = false;
        } else if let Some(list) = list {
            list.push(trimmed.to_string());
        }
    }
    for list in [&mut packages.required, &mut packages.optional] {
        list.sort();
        list.dedup();
    }
    // A package both lists name is installed by the group.
    let required = packages.required.clone();
    packages.optional.retain(|name| !required.contains(name));
    parsed
}

/// Parse batched `dnf group info group1 group2 ...` output into each
/// described group's [`ParsedGroup`], by name, by splitting on `Group:`
/// headers.
///
/// DNF outputs each group block starting with `Group: <name>`, followed
/// by Description, package lists, etc. A name described twice is kept,
/// incomplete: which block is the group's is not known.
fn parse_batched_group_info(stdout: &str) -> BTreeMap<String, ParsedGroup> {
    let mut groups: BTreeMap<String, ParsedGroup> = BTreeMap::new();
    let mut blocks: Vec<(String, String)> = Vec::new();
    for line in stdout.lines() {
        if let Some(name) = line.trim().strip_prefix("Group:") {
            blocks.push((name.trim().to_string(), String::new()));
            continue;
        }
        if let Some((_, block)) = blocks.last_mut() {
            block.push_str(line);
            block.push('\n');
        }
    }
    for (name, block) in blocks {
        let parsed = parse_group_info_packages(&block);
        match groups.entry(name) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(parsed);
            }
            std::collections::btree_map::Entry::Occupied(mut e) => e.get_mut().complete = false,
        }
    }
    groups
}

/// Build a dependency graph from `dnf repoquery --requires --resolve --recursive --installed`.
/// For each package in `added_ids`, queries its transitive dependencies as canonical
/// `name.arch` identities and filters to only those also in `added_ids`.
/// Returns `None` if dnf is unavailable or any package query fails after the initial probe.
fn classify_deps_dnf(
    exec: &dyn Executor,
    dnf: LocalDnf,
    added_ids: &HashSet<String>,
) -> Option<HashMap<String, HashSet<String>>> {
    if added_ids.is_empty() {
        return Some(HashMap::new());
    }

    let mut package_ids: Vec<&String> = added_ids.iter().collect();
    package_ids.sort();

    // Probe with first package to check if dnf is available.
    let first = package_ids[0];
    let probe = exec.run(
        "dnf",
        &dnf.rpmdb_only(&[
            "repoquery",
            "--requires",
            "--resolve",
            "--recursive",
            "--installed",
            "--queryformat",
            "%{name}.%{arch}\n",
            first,
        ]),
    );
    if !probe.success() {
        return None;
    }

    let mut depends_on: HashMap<String, HashSet<String>> = HashMap::new();
    for package_id in added_ids {
        depends_on.insert(package_id.clone(), HashSet::new());
    }

    // Parse first result.
    parse_dnf_deps(&probe.stdout, first, added_ids, &mut depends_on);

    // Query remaining packages.
    for package_id in &package_ids[1..] {
        let result = exec.run(
            "dnf",
            &dnf.rpmdb_only(&[
                "repoquery",
                "--requires",
                "--resolve",
                "--recursive",
                "--installed",
                "--queryformat",
                "%{name}.%{arch}\n",
                package_id,
            ]),
        );
        if !result.success() {
            return None;
        }
        parse_dnf_deps(&result.stdout, package_id, added_ids, &mut depends_on);
    }

    Some(depends_on)
}

/// Result of dependency graph construction, carrying whether the graph
/// already contains transitive closure (DNF `--recursive`) or only
/// direct dependencies (rpm `-qR`).
struct DepGraphResult {
    /// What installing each package may install (`RpmDepGraph::depends_on`).
    depends_on: HashMap<String, HashSet<String>>,
    /// The edges that held on the source host (`RpmDepGraph::held`): what
    /// tells the host's installation roots from their dependencies. The
    /// dnf graph is resolved on the host, so it is the same as
    /// `depends_on` there.
    held: HashMap<String, HashSet<String>>,
    /// The part of `depends_on` a real requirement establishes
    /// (`RpmDepGraph::requires`). Empty for the dnf graph, whose resolved
    /// requires cannot tell one provider from several.
    requires: HashMap<String, HashSet<String>>,
    /// Supplements that need several added packages at once. Always empty
    /// for the dnf graph, which does not follow Supplements.
    joint: Vec<JointSupplement>,
    /// The packages with a requirement that may need a package the host
    /// did not have (`RpmDepGraph::unresolved`). Every package for the
    /// dnf graph, which reads no requirement.
    unresolved: HashSet<String>,
    transitive: bool,
}

/// The direct dependency graph `classify_deps_rpm` builds.
struct RpmDepGraph {
    /// `a -> {b, ...}`: installing `a` may install each `b`, whatever the
    /// export leaves out (`DepExpr::possible`). A capability several
    /// installed packages provide credits every one of them, every operand
    /// of an `or` counts and so does every branch of a conditional.
    depends_on: HashMap<String, HashSet<String>>,
    /// The edges that held on the source host (`DepExpr::pulled`): each
    /// conditional evaluated against what was installed there and each
    /// `or` by its first operand present. The leaf fallback reads it
    /// (`graph_based_split`), to tell the host's installation roots from
    /// their dependencies: an edge that only the broader `depends_on`
    /// draws would make a root look like a dependency. `leaf_dep_tree` is
    /// built on it too, as it was before `depends_on` widened.
    held: HashMap<String, HashSet<String>>,
    /// The edges of `depends_on` that installing `a` certainly installs:
    /// `b` is the only installed provider of something `a` requires
    /// (`DepExpr::required`). A capability a base-image package or `a`
    /// itself also provides needs no added package, and one several added
    /// packages provide is a choice dnf makes, not a requirement on any of
    /// them. A weak dependency, Recommends or Supplements, is never
    /// certain: dnf skips one it cannot install, so it and every path
    /// through it stay in `depends_on` only.
    requires: HashMap<String, HashSet<String>>,
    /// Supplements no single edge can express (`JointSupplement`).
    joint: Vec<JointSupplement>,
    /// The packages with a Requires that may need a package no installed
    /// one is (`DepExpr::may_need_uninstalled`), or a dependency line
    /// the parser could not read (`PackageDeps::unread`). What installing
    /// one may need is then more than `depends_on` can name.
    unresolved: HashSet<String>,
}

/// A Supplements that pulls `package` in only when added packages from
/// every group are present together, such as `(shared-lib and desktop)`
/// with both added. An edge from each group would let a leaf that brings
/// only `shared-lib` claim `package`, which dnf would not install for it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JointSupplement {
    /// Each group is the added packages any one of which satisfies one
    /// operand of the expression.
    groups: Vec<HashSet<String>>,
    /// The supplementing package.
    package: String,
}

/// RPM query format for the dependencies of each added package: sentinel
/// format, one tagged line per dependency.
///
/// Uses the same `@@name` sentinel pattern as `RPM_FILE_OWNERSHIP_FORMAT`.
/// Each dependency tag is an array, so it goes inside its own `[...]`;
/// arrays of different lengths cannot share one. The leading tag says
/// which relation the line records (`RelationTag`):
///
/// ```text
/// @@dnf
/// R<TAB>/bin/sh
/// R<TAB>python3-dnf
/// W<TAB>(python3-dbus if NetworkManager)
/// @@httpd
/// R<TAB>/etc/mime.types
/// W<TAB>mod_http2
/// ```
///
/// A package with no entries for a tag prints nothing for that group,
/// measured on rpm 4.14.3 (UBI 8) and 4.16.1.3 (UBI 9), so a header is
/// never glued to a `(none)` marker.
///
/// Suggests (`%{SUGGESTNAME}`) and its reverse, Enhances, are left out on
/// purpose: dnf does not install them by default, so they do not explain
/// why a package is on the host.
const RPM_DEPS_FORMAT: &str = "@@%{NAME}\\n\
                               [R\\t%{REQUIRENAME}\\n]\
                               [W\\t%{RECOMMENDNAME}\\n]\
                               [S\\t%{SUPPLEMENTNAME}\\n]";

/// RPM query format for the installed provides index: one line per
/// provided capability, `name.arch<TAB>flags<TAB>version<TAB>capability`.
///
/// `%{PROVIDENAME}`, `%{PROVIDEFLAGS}` and `%{PROVIDEVERSION}` are parallel
/// arrays of the same length, so they share one `[...]`. `%{=NAME}` and
/// `%{=ARCH}` use the `=` modifier, which repeats a scalar for every array
/// element; without it rpm rejects the mix of scalar and array tags inside
/// `[...]` (see `RPM_FILE_OWNERSHIP_FORMAT`). The flags print in decimal;
/// only the comparison bits are read (`Constraint::from_provide`), and an
/// unversioned provide prints `0` and an empty version. The capability
/// comes last, so a name with a tab in it stays whole.
///
/// ```text
/// glibc.x86_64<TAB>8<TAB>2.34-60.el9<TAB>glibc
/// glibc.x86_64<TAB>0<TAB><TAB>libc.so.6()(64bit)
/// openssl-libs.x86_64<TAB>0<TAB><TAB>libssl.so.3()(64bit)
/// ```
const RPM_PROVIDES_INDEX_FORMAT: &str =
    "[%{=NAME}.%{=ARCH}\\t%{PROVIDEFLAGS}\\t%{PROVIDEVERSION}\\t%{PROVIDENAME}\\n]";

/// How a dependency line relates its package to the capability it names.
///
/// All three pull a package in on a default dnf install: rhel-bootc 9 and
/// 10 run dnf with `install_weak_deps` in effect, so Recommends and
/// Supplements are installed alongside hard requirements. Only Requires is
/// certain, though: dnf skips a weak dependency it cannot install, where a
/// hard requirement it cannot install fails the transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relation {
    /// `Requires`: the package needs a provider of the capability.
    Requires,
    /// `Recommends`: dnf installs a provider of the capability too.
    Recommends,
    /// `Supplements`: the reverse of Recommends. The package is installed
    /// when the capability is, so the capability's providers pull it in.
    Supplements,
}

impl Relation {
    /// The relation a `RPM_DEPS_FORMAT` line tag stands for.
    fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "R" => Some(Self::Requires),
            "W" => Some(Self::Recommends),
            "S" => Some(Self::Supplements),
            _ => None,
        }
    }
}

/// One package's dependencies, parsed from `RPM_DEPS_FORMAT` output.
#[derive(Debug, PartialEq)]
struct PackageDeps {
    /// The package name the `@@` sentinel gave.
    name: String,
    /// Every dependency line `DepExpr::parse` read.
    deps: Vec<(Relation, DepExpr)>,
    /// A Requires or Recommends line `DepExpr::parse` could not read,
    /// such as one nested deeper than its bound, which rpm accepts. What
    /// installing the package may install is then unknown, so
    /// `classify_deps_rpm` takes it to possibly install anything.
    unread: bool,
}

/// Build a dependency graph from three `rpm` queries and the file
/// ownership the inspector already collected.
///
/// Queries all packages' dependencies (requires, recommends, supplements)
/// in a single batched `rpm -q --queryformat` call using sentinel headers,
/// then resolves capabilities to provider packages through one `rpm -qa`
/// provides index, and file-path capabilities through `file_ownership`
/// (`ProviderIndex`).
///
/// An edge `a -> b` means installing `a` with dnf defaults installs `b`:
/// `a` requires or recommends something `b` provides, or `b` supplements
/// something `a` alone provides. A Supplements that needs several added
/// packages together becomes a `JointSupplement` instead of an edge.
///
/// Returns direct-only deps (caller must walk the graph for transitive closure).
/// Returns `None` if either query fails, or if a file requirement needs
/// `file_ownership` and the ownership query failed (`None`).
fn classify_deps_rpm(
    exec: &dyn Executor,
    added_ids: &HashSet<String>,
    file_ownership: Option<&[FileOwnershipEntry]>,
) -> Option<RpmDepGraph> {
    let mut joint: Vec<JointSupplement> = Vec::new();
    if added_ids.is_empty() {
        return Some(RpmDepGraph {
            depends_on: HashMap::new(),
            held: HashMap::new(),
            requires: HashMap::new(),
            joint,
            unresolved: HashSet::new(),
        });
    }

    let mut package_ids: Vec<&String> = added_ids.iter().collect();
    package_ids.sort();

    let mut depends_on: HashMap<String, HashSet<String>> = HashMap::new();
    for package_id in added_ids {
        depends_on.insert(package_id.clone(), HashSet::new());
    }
    let mut held = depends_on.clone();
    let mut requires = depends_on.clone();
    let mut unresolved: HashSet<String> = HashSet::new();

    // Build name→canonical-id map for sentinel header → package_id lookup.
    let name_to_ids: HashMap<&str, Vec<&String>> = {
        let mut map: HashMap<&str, Vec<&String>> = HashMap::new();
        for pid in &package_ids {
            map.entry(name_from_id(pid)).or_default().push(pid);
        }
        map
    };

    // Batch all package names into one rpm query using sentinel format.
    let pkg_names: Vec<&str> = package_ids.iter().map(|id| name_from_id(id)).collect();
    let mut args: Vec<&str> = vec!["-q", "--queryformat", RPM_DEPS_FORMAT];
    args.extend(&pkg_names);

    let result = exec.run("rpm", &args);
    if !result.success() {
        return None;
    }

    let per_pkg_deps = parse_sentinel_deps(&result.stdout);

    // Every capability named anywhere, conditions included, resolved in
    // one pass over the index.
    let wanted: HashSet<&str> = per_pkg_deps
        .iter()
        .flat_map(|pkg| pkg.deps.iter().flat_map(|(_, dep)| dep.caps()))
        .collect();
    let index = ProviderIndex::build(exec, &wanted, file_ownership)?;
    let is_added = |id: &str| added_ids.contains(id);

    for PackageDeps {
        name: pkg_name,
        deps,
        unread,
    } in &per_pkg_deps
    {
        let Some(ids) = name_to_ids.get(pkg_name.as_str()) else {
            continue;
        };
        for package_id in ids {
            // A requirement the parser could not read may name any
            // installed package, so installing this one may install every
            // other added one. Only `depends_on` says so: nothing about
            // it held on the host or is certain, so the roots and the
            // certain closures stay as the readable lines make them.
            if *unread && let Some(set) = depends_on.get_mut(package_id.as_str()) {
                set.extend(
                    added_ids
                        .iter()
                        .filter(|id| name_from_id(id) != *pkg_name)
                        .cloned(),
                );
                unresolved.insert((*package_id).clone());
            }
            for (relation, dep) in deps {
                match relation {
                    Relation::Requires | Relation::Recommends => {
                        let pulls = |prov_id: &str| {
                            added_ids.contains(prov_id) && name_from_id(prov_id) != *pkg_name
                        };
                        let add = |graph: &mut HashMap<String, HashSet<String>>,
                                   ids: HashSet<&str>| {
                            if let Some(set) = graph.get_mut(package_id.as_str()) {
                                set.extend(
                                    ids.into_iter().filter(|id| pulls(id)).map(str::to_string),
                                );
                            }
                        };
                        add(&mut held, dep.pulled(&index));
                        add(&mut depends_on, dep.possible(&index));
                        // A Recommends is never certain: dnf skips a weak
                        // dependency it cannot install.
                        if *relation == Relation::Requires {
                            // dnf fails the transaction on a requirement it
                            // cannot satisfy; it skips a weak dependency.
                            if dep.may_need_uninstalled(&index) {
                                unresolved.insert((*package_id).clone());
                            }
                            // A base-image package, or this package itself,
                            // is there whenever this package is installed.
                            let assured =
                                |id: &str| !added_ids.contains(id) || name_from_id(id) == *pkg_name;
                            add(&mut requires, dep.required(&index, &assured));
                        }
                    }
                    Relation::Supplements => {
                        // `None` (too many clauses) drops the expression,
                        // as an unreadable one is dropped.
                        let Some(SupplementTriggers::Clauses(clauses)) =
                            dep.supplement_triggers(&index, &is_added)
                        else {
                            continue;
                        };
                        for clause in clauses {
                            // A package does not pull itself in. A group it
                            // alone satisfies needs it present already, so
                            // that clause never fires.
                            let Some(groups) = clause
                                .into_iter()
                                .map(|group| {
                                    let group: HashSet<String> = group
                                        .into_iter()
                                        .filter(|id| name_from_id(id) != *pkg_name)
                                        .map(str::to_string)
                                        .collect();
                                    (!group.is_empty()).then_some(group)
                                })
                                .collect::<Option<Vec<_>>>()
                            else {
                                continue;
                            };
                            if let [group] = groups.as_slice() {
                                // Any member of the group triggers it, so
                                // each one installing may pull the package
                                // in. Never certainly: a Supplements is a
                                // weak dependency, which dnf skips when it
                                // cannot install the package.
                                for prov_id in group {
                                    for graph in [&mut depends_on, &mut held] {
                                        if let Some(set) = graph.get_mut(prov_id) {
                                            set.insert((*package_id).clone());
                                        }
                                    }
                                }
                            } else {
                                joint.push(JointSupplement {
                                    groups,
                                    package: (*package_id).clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    Some(RpmDepGraph {
        depends_on,
        held,
        requires,
        joint,
        unresolved,
    })
}

/// Parse batched `RPM_DEPS_FORMAT` output into per-package dependency
/// lists. `rpmlib(...)` requirements name rpm features, not packages, and
/// are skipped. A Requires or Recommends `DepExpr::parse` cannot read
/// marks its package `unread`; a Supplements it cannot read is dropped,
/// as one that expands too far is.
fn parse_sentinel_deps(stdout: &str) -> Vec<PackageDeps> {
    let mut results: Vec<PackageDeps> = Vec::new();

    for line in stdout.lines() {
        if let Some(name) = line.trim().strip_prefix("@@") {
            results.push(PackageDeps {
                name: name.to_string(),
                deps: Vec::new(),
                unread: false,
            });
            continue;
        }
        let Some(PackageDeps { deps, unread, .. }) = results.last_mut() else {
            continue;
        };
        let Some((tag, dep)) = line.split_once('\t') else {
            continue;
        };
        let Some(relation) = Relation::from_tag(tag) else {
            continue;
        };
        let dep = dep.trim();
        if dep.is_empty() || dep.starts_with("rpmlib(") {
            continue;
        }
        match DepExpr::parse(dep) {
            Some(expr) => {
                if !deps.contains(&(relation, expr.clone())) {
                    deps.push((relation, expr));
                }
            }
            None => *unread |= relation != Relation::Supplements,
        }
    }

    results
}

/// Extract the package name from a canonical `name.arch` identity.
fn name_from_id(id: &str) -> &str {
    id.rsplit_once('.').map_or(id, |(name, _)| name)
}

/// Filter `rpm -qR` output to usable capability names.
///
/// Skips lines starting with `rpmlib(` or `/`, and takes only the first
/// whitespace-separated field (capability name without version constraints).
#[cfg(test)]
fn filter_capabilities(stdout: &str) -> Vec<String> {
    let mut caps = Vec::new();
    for line in stdout.lines() {
        let cap = line.trim();
        if cap.is_empty() || cap.starts_with("rpmlib(") || cap.starts_with('/') {
            continue;
        }
        // Take the first field (before any whitespace version constraint).
        let name = cap.split_whitespace().next().unwrap_or(cap);
        if !name.is_empty() {
            caps.push(name.to_string());
        }
    }
    caps.sort();
    caps.dedup();
    caps
}

/// The installed providers of the capabilities a dependency graph needs.
///
/// Built from one `rpm -qa` provides index plus the file ownership the
/// inspector already collected, so resolving costs one process however
/// many capabilities there are. Each capability maps to its own providers
/// only. Resolving a batch of capabilities with
/// `rpm -q --whatprovides cap1 cap2 ...` cannot do that: the output is a
/// flat list of NEVRAs with nothing saying which capability a line
/// answers, and crediting every provider in a batch to every capability in
/// it made unrelated packages depend on each other.
///
/// A plain requirement is matched by name, as `--whatprovides <name>`
/// matches it, since its version is not queried. A capability inside a
/// rich dependency carries its version comparison, and only providers whose
/// provided version meets it count (`Atom::accepts`), so a condition such
/// as `engine >= 2` fails when only `engine = 1` is installed. A file-path
/// capability (`/usr/bin/perl`) is provided by a package that lists it in
/// its provides (bash provides `/bin/sh`) or owns the file, the two places
/// `--whatprovides` looks. Paths are compared in their `/usr` form, since
/// a package built without usrmerge records `/bin/...` where a requirement
/// may name `/usr/bin/...`, or the other way round.
///
/// Providers are every installed package, base image included, so a rich
/// dependency's condition can be checked against the whole host; the
/// caller filters edges to the added set.
struct ProviderIndex {
    providers: HashMap<String, Vec<Provide>>,
}

/// One installed package's provide of a capability.
struct Provide {
    /// The provider's canonical `name.arch` id.
    id: String,
    /// The provided version, `None` when unversioned. File ownership
    /// provides a path without a version.
    version: Option<Constraint>,
}

impl ProviderIndex {
    /// Look up every capability in `wanted`. Returns `None` if the provides
    /// index query fails, or if `wanted` holds a file path and file ownership
    /// is unavailable, so classification falls back to dnf rather than
    /// reading as a graph missing those edges.
    fn build(
        exec: &dyn Executor,
        wanted: &HashSet<&str>,
        file_ownership: Option<&[FileOwnershipEntry]>,
    ) -> Option<Self> {
        let mut providers: HashMap<String, Vec<Provide>> = HashMap::new();
        if wanted.is_empty() {
            return Some(Self { providers });
        }

        let result = exec.run("rpm", &["-qa", "--queryformat", RPM_PROVIDES_INDEX_FORMAT]);
        if !result.success() {
            return None;
        }

        // Wanted paths keyed by their `/usr` form, back to the spelling the
        // dependency used.
        let mut wanted_paths: HashMap<String, Vec<&str>> = HashMap::new();
        for cap in wanted.iter().filter(|c| c.starts_with('/')) {
            wanted_paths.entry(usr_form(cap)).or_default().push(cap);
        }

        // File ownership is keyed by package name, so map names back to
        // canonical ids. Every package provides at least its own name, so
        // the index lists every installed id.
        let mut ids_by_name: HashMap<&str, HashSet<&str>> = HashMap::new();
        for line in result.stdout.lines() {
            let mut fields = line.splitn(4, '\t');
            let (Some(provider_id), Some(flags), Some(version), Some(cap)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            ids_by_name
                .entry(name_from_id(provider_id))
                .or_default()
                .insert(provider_id);
            let cap = cap.trim();
            // Unparsable flags read as an unversioned provide, which matches
            // by name as every capability did before versions were read.
            let provided = flags
                .trim()
                .parse()
                .ok()
                .and_then(|flags| Constraint::from_provide(flags, version.trim()));
            let mut credit = |cap: &str| {
                providers.entry(cap.to_string()).or_default().push(Provide {
                    id: provider_id.to_string(),
                    version: provided.clone(),
                });
            };
            if wanted.contains(cap) {
                credit(cap);
            }
            if cap.starts_with('/') {
                for spelling in wanted_paths.get(&usr_form(cap)).into_iter().flatten() {
                    credit(spelling);
                }
            }
        }

        if !wanted_paths.is_empty() {
            // Most file requirements (`/usr/bin/perl`) are answered only by
            // ownership. Without it those edges would vanish while the tree
            // still looked complete.
            for entry in file_ownership? {
                let Some(ids) = ids_by_name.get(entry.package_name.as_str()) else {
                    continue;
                };
                for path in &entry.paths {
                    for spelling in wanted_paths.get(&usr_form(path)).into_iter().flatten() {
                        providers
                            .entry((*spelling).to_string())
                            .or_default()
                            .extend(ids.iter().map(|id| Provide {
                                id: (*id).to_string(),
                                version: None,
                            }));
                    }
                }
            }
        }

        Some(Self { providers })
    }
}

impl Providers for ProviderIndex {
    fn providers(&self, atom: &Atom) -> HashSet<&str> {
        self.providers
            .get(atom.name())
            .into_iter()
            .flatten()
            .filter(|p| atom.accepts(p.version.as_ref()))
            .map(|p| p.id.as_str())
            .collect()
    }
}

/// The `/usr` form of a path, so `/bin/sh` and `/usr/bin/sh` compare equal.
fn usr_form(path: &str) -> String {
    if crate::rpm_ownership::USRMERGE_LEGACY_PREFIXES
        .iter()
        .any(|p| path.starts_with(p))
    {
        format!("/usr{path}")
    } else {
        path.to_string()
    }
}
/// Classify `packages_added` into leaf (user-intent) and auto (transitive dependency)
/// sets using canonical `name.arch` identities. If dependency classification is
/// unavailable or incomplete, returns explicit degraded-mode metadata instead of
/// successful-looking fallback data.
///
/// Baseline suppression is handled at the inspector level (not here) so that ALL
/// packages_added — leaf and auto alike — are checked against the baseline, and
/// the suppressed set survives even when leaf classification degrades.
fn classify_leaf_auto(
    exec: &dyn Executor,
    dnf: LocalDnf,
    packages_added: &[PackageEntry],
    baseline_names: &HashSet<String>,
    file_ownership: Option<&[FileOwnershipEntry]>,
) -> LeafClassification {
    let added_ids: HashSet<String> = packages_added.iter().map(canonical_package_id).collect();

    let user_installed = query_user_installed(exec, dnf);

    // Try rpm-based dep resolution first (fast), fall back to DNF (slow).
    let graph = if let Some(rpm_graph) = classify_deps_rpm(exec, &added_ids, file_ownership) {
        DepGraphResult {
            depends_on: rpm_graph.depends_on,
            held: rpm_graph.held,
            requires: rpm_graph.requires,
            joint: rpm_graph.joint,
            unresolved: rpm_graph.unresolved,
            transitive: false,
        }
    } else if let Some(dnf_deps) = classify_deps_dnf(exec, dnf, &added_ids) {
        DepGraphResult {
            held: dnf_deps.clone(),
            depends_on: dnf_deps,
            requires: HashMap::new(),
            joint: Vec::new(),
            unresolved: added_ids.clone(),
            transitive: true,
        }
    } else {
        return LeafClassification::unavailable();
    };

    let depends_on = &graph.depends_on;

    let (mut leaf, mut auto): (Vec<String>, Vec<String>) = if let Some(ref ui) = user_installed {
        let leaf_set: HashSet<&String> = ui.intersection(&added_ids).collect();
        if leaf_set.is_empty() && !added_ids.is_empty() {
            // Fallback to graph-based when userinstalled has no overlap with added
            graph_based_split(&added_ids, &graph.held, &graph.joint)
        } else {
            let mut l = Vec::new();
            let mut a = Vec::new();
            for package_id in &added_ids {
                if leaf_set.contains(package_id) {
                    l.push(package_id.clone());
                } else {
                    a.push(package_id.clone());
                }
            }
            (l, a)
        }
    } else {
        graph_based_split(&added_ids, &graph.held, &graph.joint)
    };

    leaf.sort();
    auto.retain(|pkg| !baseline_names.contains(pkg));
    auto.sort();

    // Per-root closures: for each leaf and each auto package, what
    // installing it installs among the classified packages. An auto
    // package's closure is what installing it on its own brings, which an
    // export that carries it (an enabled unit's owner, or one the operator
    // includes) needs as much as a leaf's. The closures keep leaves too: a
    // dependency the operator also installed is still installed by
    // whatever needs it, and a fleet whose other hosts have it as a
    // dependency drops it.
    //
    // Two closures per root. `dep_closures` follows only the edges a real
    // requirement establishes (`DepGraphResult::requires`), so a package
    // in it is installed whatever the export leaves out: only that can
    // put back the unit command of a package the operator excluded. A
    // joint Supplements is weak and never fires there. `dep_alternatives`
    // holds the rest of what the root may install, a provider dnf may pick
    // among several, a branch the image may take, a weak dependency, and
    // what each of those brings, so a package in neither is never
    // installed by it.
    let classified: HashSet<&str> = leaf.iter().chain(&auto).map(|s| s.as_str()).collect();
    let closure = |root: &str,
                   graph_edges: &HashMap<String, HashSet<String>>,
                   joint: &[JointSupplement]|
     -> BTreeSet<String> {
        // DNF --recursive already gave the transitive closure; rpm gives
        // only direct deps, so walk the graph.
        let reachable: HashSet<String> = if graph.transitive {
            graph_edges.get(root).cloned().unwrap_or_default()
        } else {
            leaf_closure(root, graph_edges, joint)
        };
        reachable
            .into_iter()
            .filter(|d| d != root && classified.contains(d.as_str()))
            .collect()
    };
    let mut dep_closures: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut dep_alternatives: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in &classified {
        let may_install = closure(id, depends_on, &graph.joint);
        let installs = closure(id, &graph.requires, &[]);
        dep_alternatives.insert(
            id.to_string(),
            may_install.difference(&installs).cloned().collect(),
        );
        dep_closures.insert(id.to_string(), installs.into_iter().collect());
    }
    // The leaf tree keeps its released meaning: every auto package the
    // leaf pulled in on the source host, along the edges that held there
    // (`DepGraphResult::held`). The Containerfile routes a package from a
    // host-disabled repo into the transaction that enables it on this
    // tree alone, so a provider the image may only pick is never named
    // there. Refine reads it for the leaf default.
    let auto_set: HashSet<&str> = auto.iter().map(|s| s.as_str()).collect();
    let dep_tree: serde_json::Map<String, serde_json::Value> = leaf
        .iter()
        .map(|lf| {
            let auto_deps: BTreeSet<String> = closure(lf, &graph.held, &graph.joint)
                .into_iter()
                .filter(|d| auto_set.contains(d.as_str()))
                .collect();
            (lf.clone(), serde_json::json!(auto_deps))
        })
        .collect();
    let unresolved: BTreeSet<String> = graph
        .unresolved
        .iter()
        .filter(|id| classified.contains(id.as_str()))
        .cloned()
        .collect();

    LeafClassification::authoritative(
        leaf,
        auto,
        serde_json::Value::Object(dep_tree),
        dep_closures,
        dep_alternatives,
        unresolved.into_iter().collect(),
    )
}

/// Everything installing `leaf` installs: the packages reachable along
/// `depends_on`, plus each joint Supplements whose groups all have a member
/// among `leaf` and what it reaches, and whatever that package reaches in
/// turn. The leaf itself is in the set only if a cycle leads back to it.
fn leaf_closure(
    leaf: &str,
    depends_on: &HashMap<String, HashSet<String>>,
    joint: &[JointSupplement],
) -> HashSet<String> {
    let mut reachable: HashSet<String> = HashSet::new();
    let mut stack: Vec<&str> = depends_on
        .get(leaf)
        .map(|deps| deps.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let mut fired = vec![false; joint.len()];
    loop {
        while let Some(dep) = stack.pop() {
            if reachable.insert(dep.to_string())
                && let Some(next_deps) = depends_on.get(dep)
            {
                stack.extend(next_deps.iter().map(String::as_str));
            }
        }
        let present = |id: &String| id == leaf || reachable.contains(id);
        for (rule, fired) in joint.iter().zip(fired.iter_mut()) {
            if !*fired && rule.groups.iter().all(|g| g.iter().any(present)) {
                *fired = true;
                stack.push(&rule.package);
            }
        }
        if stack.is_empty() {
            return reachable;
        }
    }
}

/// Graph-based fallback: package identities depended on by other added packages are
/// auto; package identities not depended on by anything are leaf. A package a
/// joint Supplements pulls in counts as depended on.
///
/// `held` is the graph of what held on the source host
/// (`RpmDepGraph::held`), never the broader one of what the image may
/// install: an edge drawn only because a branch could apply in the image
/// would turn a root into a dependency of what it requires.
///
/// A dependency cycle no root reaches, such as two packages that require
/// each other with nothing requiring either, is auto, as released: one of
/// its members was installed by someone, but which is not known.
fn graph_based_split(
    added_ids: &HashSet<String>,
    held: &HashMap<String, HashSet<String>>,
    joint: &[JointSupplement],
) -> (Vec<String>, Vec<String>) {
    let mut depended_on: HashSet<String> = HashSet::new();
    let edge_targets = held.values().flatten();
    for dep in edge_targets.chain(joint.iter().map(|rule| &rule.package)) {
        if added_ids.contains(dep) {
            depended_on.insert(dep.clone());
        }
    }
    let mut leaf = Vec::new();
    let mut auto = Vec::new();
    for package_id in added_ids {
        if depended_on.contains(package_id) {
            auto.push(package_id.clone());
        } else {
            leaf.push(package_id.clone());
        }
    }
    (leaf, auto)
}

/// Parse dnf dependency output lines and record which added package identity
/// `package_id` depends on.
fn parse_dnf_deps(
    stdout: &str,
    package_id: &str,
    added_ids: &HashSet<String>,
    depends_on: &mut HashMap<String, HashSet<String>>,
) {
    for line in stdout.lines() {
        let dep = line.trim();
        if dep.is_empty() || dep == package_id {
            continue;
        }
        if added_ids.contains(dep)
            && let Some(deps) = depends_on.get_mut(package_id)
        {
            deps.insert(dep.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::traits::progress::{NullProgress, VecProgress};
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::progress::{MetricKind, ProgressEvent, StepId, StepOutcome};

    fn test_os_release() -> OsRelease {
        OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        }
    }

    /// Build a MockExecutor with canned RPM data for inspector tests.
    fn build_rpm_mock_executor() -> MockExecutor {
        let rpm_qa_output = "\
0:bash-5.2.26-3.el9.x86_64
0:vim-enhanced-9.0.1592-1.el9.x86_64
0:httpd-2.4.57-5.el9.x86_64
(none):tzdata-2024a-1.el9.noarch
0:gpg-pubkey-fd431d51-4ae0493b.x86_64
";
        // File ownership output: sentinel format (@@name header + paths).
        // Covers /etc (for owned_paths) and non-/etc (for completeness).
        let file_ownership_output = "\
@@bash
/etc/profile.d/bash_completion.sh
/usr/bin/bash
@@httpd
/etc/httpd/conf/httpd.conf
/etc/httpd/conf.d/ssl.conf
/usr/sbin/httpd
@@vim-enhanced
/usr/bin/vim
@@tzdata
/usr/share/zoneinfo/UTC
";
        with_no_ghost_paths(MockExecutor::new())
            .with_command(
                &format!("rpm -qa --queryformat {}\n", RPM_QA_FORMAT),
                ExecResult {
                    stdout: rpm_qa_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_FILE_OWNERSHIP_FORMAT),
                ExecResult {
                    stdout: file_ownership_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_dir("/etc/yum.repos.d", vec!["redhat.repo", "epel.repo"])
            .with_file(
                "/etc/yum.repos.d/redhat.repo",
                "[rhel-9-baseos]\nname=RHEL 9 BaseOS\n",
            )
            .with_file(
                "/etc/yum.repos.d/epel.repo",
                "[epel]\nname=EPEL 9\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9\n",
            )
            .with_file(
                "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9",
                "-----BEGIN PGP PUBLIC KEY BLOCK-----\ntest-key-data\n",
            )
            .with_dir("/etc/dnf/modules.d", vec!["nodejs.module"])
            .with_file(
                "/etc/dnf/modules.d/nodejs.module",
                "name=nodejs\nstream=18\nprofiles=default\n",
            )
            // rpm -Va returns some verification diffs (package-mode only)
            .with_command(
                "rpm -Va",
                ExecResult {
                    stdout: "S.5....T.  c /etc/httpd/conf/httpd.conf\n".into(),
                    exit_code: 1, // rpm -Va returns non-zero when diffs found
                    ..Default::default()
                },
            )
    }

    /// `mock` with the file-flags query answering no `%ghost` path.
    fn with_no_ghost_paths(mock: MockExecutor) -> MockExecutor {
        mock.with_command(&flags_query_key(), ExecResult::default())
    }

    #[test]
    fn test_rpm_inspector_trait() {
        let inspector = RpmInspector::new();
        assert_eq!(inspector.id(), InspectorId::Rpm);
        assert!(
            inspector
                .applicable_to()
                .contains(&SourceSystemKind::PackageBased)
        );
        assert!(
            inspector
                .applicable_to()
                .contains(&SourceSystemKind::RpmOstree)
        );
        assert!(inspector.applicable_to().contains(&SourceSystemKind::Bootc));
    }

    #[test]
    fn test_rpm_inspector_produces_section_data() {
        let exec = build_rpm_mock_executor();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        if let SectionData::Rpm(rpm) = &output.section {
            // gpg-pubkey filtered, 4 real packages remain — all Added (no baseline)
            assert_eq!(rpm.packages_added.len(), 4);
            assert!(rpm.base_image_only.is_empty());

            // Verify specific packages
            let names: Vec<&str> = rpm.packages_added.iter().map(|p| p.name.as_str()).collect();
            assert!(names.contains(&"bash"));
            assert!(names.contains(&"vim-enhanced"));
            assert!(names.contains(&"httpd"));
            assert!(names.contains(&"tzdata"));
            assert!(!names.contains(&"gpg-pubkey")); // filtered

            // All classified as Added
            assert!(
                rpm.packages_added
                    .iter()
                    .all(|p| p.state == PackageState::Added)
            );

            // Supplementary data
            assert_eq!(rpm.repo_files.len(), 2);
            assert_eq!(rpm.gpg_keys.len(), 1);
            assert_eq!(rpm.module_streams.len(), 1);
            assert_eq!(rpm.module_streams[0].module_name, "nodejs");

            // rpm -Va collected for package-mode
            assert_eq!(rpm.rpm_va.len(), 1);
            assert_eq!(rpm.rpm_va[0].path, "/etc/httpd/conf/httpd.conf");
            assert!(rpm.rpm_va_complete, "rpm -Va exited 1 with its report");

            // File ownership collected
            assert!(
                !rpm.file_ownership.is_empty(),
                "file_ownership should be populated"
            );
            let httpd_ownership = rpm
                .file_ownership
                .iter()
                .find(|e| e.package_name == "httpd");
            assert!(
                httpd_ownership.is_some(),
                "httpd should have ownership data"
            );
            let httpd_paths = &httpd_ownership.unwrap().paths;
            assert!(httpd_paths.contains(&"/etc/httpd/conf/httpd.conf".to_string()));
            assert!(httpd_paths.contains(&"/etc/httpd/conf.d/ssl.conf".to_string()));
        } else {
            panic!("expected SectionData::Rpm");
        }
    }

    #[test]
    fn test_rpm_inspector_bootc_skips_rpm_va() {
        let rpm_qa_output = "0:bash-5.2.26-3.el9.x86_64\n";
        let exec = with_no_ghost_paths(MockExecutor::new()).with_command(
            &format!("rpm -qa --queryformat {}\n", RPM_QA_FORMAT),
            ExecResult {
                stdout: rpm_qa_output.into(),
                exit_code: 0,
                ..Default::default()
            },
        );
        let source = SourceSystem::Bootc {
            os_release: test_os_release(),
            booted_image: "registry.redhat.io/rhel9/rhel-bootc:9.4".into(),
            staged_image: None,
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        if let SectionData::Rpm(rpm) = &output.section {
            assert!(rpm.rpm_va.is_empty(), "bootc should skip rpm -Va");
            assert!(!rpm.rpm_va_complete, "a skipped rpm -Va verified nothing");
            assert!(
                !output
                    .warnings
                    .iter()
                    .any(inspectah_core::types::rpm::is_rpm_va_failed_warning),
                "a skipped rpm -Va is not a failed one"
            );
        } else {
            panic!("expected SectionData::Rpm");
        }
    }

    #[test]
    fn test_rpm_inspector_fails_on_empty_packages() {
        let exec = MockExecutor::new().with_command(
            &format!("rpm -qa --queryformat {}\n", RPM_QA_FORMAT),
            ExecResult {
                stdout: "".into(),
                exit_code: 0,
                ..Default::default()
            },
        );
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let result = RpmInspector::new().inspect(&ctx, &NullProgress);
        assert!(matches!(result, Err(InspectorError::Failed { .. })));
    }

    /// A query that did not run reports why, not that rpm listed nothing.
    #[test]
    fn test_rpm_inspector_failure_carries_the_query_stderr() {
        const NOT_RUN: &str = "not run: no rpm database was found in /var/lib/rpm";
        let exec = MockExecutor::new().with_command(
            &format!("rpm -qa --queryformat {}\n", RPM_QA_FORMAT),
            ExecResult {
                stderr: format!("{NOT_RUN}\n"),
                exit_code: 1,
                ..Default::default()
            },
        );
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let Err(InspectorError::Failed { reason }) =
            RpmInspector::new().inspect(&ctx, &NullProgress)
        else {
            panic!("expected the inspector to fail");
        };
        assert_eq!(reason, format!("rpm -qa: {NOT_RUN}"));
    }

    // --- build_baseline tests ---

    #[test]
    fn test_build_baseline_none_returns_empty() {
        let inspector = RpmInspector::new();
        let result = inspector.build_baseline(None);
        assert!(result.is_empty());
    }

    #[test]
    fn test_build_baseline_converts_baseline_data() {
        use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};

        let mut packages = std::collections::HashMap::new();
        packages.insert(
            "bash".to_string(),
            BaselinePackageEntry {
                name: "bash".to_string(),
                epoch: Some("0".to_string()),
                version: "5.2.26".to_string(),
                release: "3.el9".to_string(),
                arch: "x86_64".to_string(),
            },
        );
        packages.insert(
            "kernel".to_string(),
            BaselinePackageEntry {
                name: "kernel".to_string(),
                epoch: None,
                version: "5.14.0".to_string(),
                release: "503.el9".to_string(),
                arch: "x86_64".to_string(),
            },
        );

        let baseline_data = BaselineData {
            image_digest: "sha256:abc123".to_string(),
            packages,
            extracted_at: "2026-05-17T00:00:00Z".to_string(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let inspector = RpmInspector::new();
        let result = inspector.build_baseline(Some(&baseline_data));

        assert_eq!(result.len(), 2);

        // bash keyed by name.arch
        let bash = result.get("bash.x86_64").expect("bash.x86_64 should exist");
        assert_eq!(bash.name, "bash");
        assert_eq!(bash.epoch, "0");
        assert_eq!(bash.version, "5.2.26");
        assert_eq!(bash.release, "3.el9");
        assert_eq!(bash.state, PackageState::BaseImageOnly);
        assert!(!bash.disposition.is_included());

        // kernel with None epoch -> empty string
        let kernel = result
            .get("kernel.x86_64")
            .expect("kernel.x86_64 should exist");
        assert_eq!(kernel.name, "kernel");
        assert_eq!(kernel.epoch, "");
        assert_eq!(kernel.version, "5.14.0");
        assert_eq!(kernel.state, PackageState::BaseImageOnly);
        assert!(!kernel.disposition.is_included());
    }

    #[test]
    fn test_rpm_inspector_with_baseline_classifies_correctly() {
        use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};

        // Baseline has bash and vim-enhanced at specific versions
        // Keys use name.arch format (matching real baseline extractor output)
        let mut packages = std::collections::HashMap::new();
        packages.insert(
            "bash.x86_64".to_string(),
            BaselinePackageEntry {
                name: "bash".to_string(),
                epoch: Some("0".to_string()),
                version: "5.2.26".to_string(),
                release: "3.el9".to_string(),
                arch: "x86_64".to_string(),
            },
        );
        packages.insert(
            "vim-enhanced.x86_64".to_string(),
            BaselinePackageEntry {
                name: "vim-enhanced".to_string(),
                epoch: Some("0".to_string()),
                version: "9.0.1592".to_string(),
                release: "1.el9".to_string(),
                arch: "x86_64".to_string(),
            },
        );

        let baseline_data = BaselineData {
            image_digest: "sha256:abc123".to_string(),
            packages,
            extracted_at: "2026-05-17T00:00:00Z".to_string(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let exec = build_rpm_mock_executor();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: Some(&baseline_data),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();

        if let SectionData::Rpm(rpm) = &output.section {
            // Baseline packages (bash, vim-enhanced) are filtered out of
            // packages_added — only the delta (httpd, tzdata) remains.
            assert_eq!(rpm.packages_added.len(), 2);
            let added_names: Vec<&str> =
                rpm.packages_added.iter().map(|p| p.name.as_str()).collect();
            assert!(added_names.contains(&"httpd"));
            assert!(added_names.contains(&"tzdata"));
            assert!(
                !added_names.contains(&"bash"),
                "bash is in baseline, should be filtered from packages_added"
            );
            assert!(
                !added_names.contains(&"vim-enhanced"),
                "vim-enhanced is in baseline, should be filtered from packages_added"
            );

            // base_image_only: baseline packages NOT on host — both baseline
            // packages (bash, vim-enhanced) ARE on the host, so this is empty
            assert!(
                rpm.base_image_only.is_empty(),
                "all baseline packages are on host, so base_image_only should be empty"
            );

            // baseline_suppressed should list the filtered-out packages
            let suppressed = rpm
                .baseline_suppressed
                .as_ref()
                .expect("baseline_suppressed should be Some");
            assert!(suppressed.contains(&"bash.x86_64".to_string()));
            assert!(suppressed.contains(&"vim-enhanced.x86_64".to_string()));
        } else {
            panic!("expected SectionData::Rpm");
        }

        // Should NOT have the no-baseline warning
        assert!(
            !output
                .warnings
                .iter()
                .any(|w| w.message.contains("no baseline")),
            "should not warn about no baseline when baseline is provided"
        );
    }

    /// Regression test for the baseline filter bug (commit e324d65).
    ///
    /// Before the fix, `packages_added` contained ALL host packages (including
    /// baseline overlap) when passed to `populate_source_repos` and
    /// `classify_leaf_auto` → `classify_deps_dnf`. This caused expensive DNF
    /// queries on base-image packages that don't need resolution.
    ///
    /// The guard works by stubbing `dnf repoquery --requires --resolve` for
    /// ONLY the 3 delta packages. If someone reverts the `.retain()` filter,
    /// `classify_deps_dnf` will probe `bash.x86_64` first (alphabetically
    /// sorted), find no stub, get exit_code 127, return `None`, and the whole
    /// leaf classification degrades — `leaf_packages` becomes `None`.
    #[test]
    fn test_baseline_filter_prevents_dnf_queries_on_base_packages() {
        use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};

        // 8 host packages: 5 overlap with baseline, 3 are delta-only.
        let rpm_qa_output = "\
0:bash-5.2.26-3.el9.x86_64
0:glibc-2.34-60.el9.x86_64
0:kernel-5.14.0-503.el9.x86_64
0:coreutils-8.32-34.el9.x86_64
0:vim-enhanced-9.0.1592-1.el9.x86_64
0:httpd-2.4.57-5.el9.x86_64
0:nodejs-18.19.0-1.el9.x86_64
0:redis-7.0.12-1.el9.x86_64
";
        let file_ownership_output = "\
@@bash
/etc/profile.d/bash_completion.sh
@@httpd
/etc/httpd/conf/httpd.conf
";

        // Baseline: the 5 packages that overlap with host.
        let mut packages = std::collections::HashMap::new();
        for (name, ver, rel) in [
            ("bash", "5.2.26", "3.el9"),
            ("glibc", "2.34", "60.el9"),
            ("kernel", "5.14.0", "503.el9"),
            ("coreutils", "8.32", "34.el9"),
            ("vim-enhanced", "9.0.1592", "1.el9"),
        ] {
            packages.insert(
                format!("{name}.x86_64"),
                BaselinePackageEntry {
                    name: name.to_string(),
                    epoch: Some("0".to_string()),
                    version: ver.to_string(),
                    release: rel.to_string(),
                    arch: "x86_64".to_string(),
                },
            );
        }

        let baseline_data = BaselineData {
            image_digest: "sha256:regression-test".to_string(),
            packages,
            extracted_at: "2026-05-29T00:00:00Z".to_string(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        // Build executor with stubs for ONLY the 3 delta packages' dep queries.
        // If the baseline filter is reverted, classify_deps_dnf will probe
        // "bash.x86_64" first (alphabetical sort), find no stub (exit 127),
        // and return None — making leaf_packages None (Degraded).
        let exec = with_no_ghost_paths(MockExecutor::new())
            .with_command(
                &format!("rpm -qa --queryformat {}\n", RPM_QA_FORMAT),
                ExecResult {
                    stdout: rpm_qa_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_FILE_OWNERSHIP_FORMAT),
                ExecResult {
                    stdout: file_ownership_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_dir("/etc/yum.repos.d", vec!["redhat.repo"])
            .with_file(
                "/etc/yum.repos.d/redhat.repo",
                "[rhel-9-baseos]\nname=RHEL 9 BaseOS\n",
            )
            .with_dir("/etc/dnf/modules.d", vec![])
            .with_command(
                "rpm -Va",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // dnf repoquery --userinstalled: only delta packages are user-installed
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "httpd.x86_64\nnodejs.x86_64\nredis.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            // dnf repoquery --requires --resolve: stubs for the 3 delta packages ONLY.
            // httpd is alphabetically first among delta — this is the probe.
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n httpd.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n nodejs.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n redis.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "".into(),
                    stderr: String::new(),
                },
            )
            // Source repo attribution: probe is first package alphabetically (httpd),
            // then remaining in a single batch.
            .with_command(
                "dnf repoquery --installed --queryformat %{name} %{arch} %{from_repo}\n httpd",
                ExecResult {
                    exit_code: 0,
                    stdout: "httpd x86_64 rhel-9-appstream\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --installed --queryformat %{name} %{arch} %{from_repo}\n nodejs redis",
                ExecResult {
                    exit_code: 0,
                    stdout: "nodejs x86_64 rhel-9-appstream\nredis x86_64 epel\n".into(),
                    stderr: String::new(),
                },
            );

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            baseline_data: Some(&baseline_data),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            rpm_state: None,
        };
        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();

        if let SectionData::Rpm(rpm) = &output.section {
            // Primary regression guard: leaf_packages is Some (not degraded).
            // If .retain() is reverted, classify_deps_dnf probes "bash.x86_64"
            // (no stub) → exit 127 → returns None → leaf_packages = None.
            assert!(
                rpm.leaf_packages.is_some(),
                "leaf_packages should be Some (dep tree completed); \
                 None means DNF queried base packages without stubs — \
                 baseline filter regression"
            );

            // packages_added should contain only the 3 delta packages.
            assert_eq!(
                rpm.packages_added.len(),
                3,
                "expected 3 delta packages, got {}",
                rpm.packages_added.len()
            );
            let added_names: Vec<&str> =
                rpm.packages_added.iter().map(|p| p.name.as_str()).collect();
            assert!(added_names.contains(&"httpd"));
            assert!(added_names.contains(&"nodejs"));
            assert!(added_names.contains(&"redis"));

            // baseline_suppressed should list the 5 overlapping base packages.
            let suppressed = rpm
                .baseline_suppressed
                .as_ref()
                .expect("baseline_suppressed should be Some");
            assert_eq!(
                suppressed.len(),
                5,
                "expected 5 suppressed base packages, got {}",
                suppressed.len()
            );
            assert!(suppressed.contains(&"bash.x86_64".to_string()));
            assert!(suppressed.contains(&"glibc.x86_64".to_string()));
            assert!(suppressed.contains(&"kernel.x86_64".to_string()));
            assert!(suppressed.contains(&"coreutils.x86_64".to_string()));
            assert!(suppressed.contains(&"vim-enhanced.x86_64".to_string()));

            // Leaf/auto classification should only reference delta packages.
            if let Some(ref leaf) = rpm.leaf_packages {
                for pkg_id in leaf {
                    assert!(
                        !pkg_id.starts_with("bash.")
                            && !pkg_id.starts_with("glibc.")
                            && !pkg_id.starts_with("kernel.")
                            && !pkg_id.starts_with("coreutils.")
                            && !pkg_id.starts_with("vim-enhanced."),
                        "leaf_packages should not reference base package: {pkg_id}"
                    );
                }
            }
            if let Some(ref auto) = rpm.auto_packages {
                for pkg_id in auto {
                    assert!(
                        !pkg_id.starts_with("bash.")
                            && !pkg_id.starts_with("glibc.")
                            && !pkg_id.starts_with("kernel.")
                            && !pkg_id.starts_with("coreutils.")
                            && !pkg_id.starts_with("vim-enhanced."),
                        "auto_packages should not reference base package: {pkg_id}"
                    );
                }
            }
        } else {
            panic!("expected SectionData::Rpm");
        }
    }

    // --- query_user_installed tests ---

    #[test]
    fn query_user_installed_parses_canonical_ids() {
        let exec = MockExecutor::new().with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                stdout: "vim.x86_64\nhtop.noarch\nnginx.aarch64\n".into(),
                exit_code: 0,
                stderr: String::new(),
            },
        );
        let result = query_user_installed(&exec, LocalDnf::default());
        assert!(result.is_some());
        let names = result.unwrap();
        assert_eq!(names.len(), 3);
        assert!(names.contains("vim.x86_64"));
        assert!(names.contains("htop.noarch"));
        assert!(names.contains("nginx.aarch64"));
    }

    #[test]
    fn query_user_installed_returns_none_on_failure() {
        let exec = MockExecutor::new().with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "dnf not found".into(),
            },
        );
        let result = query_user_installed(&exec, LocalDnf::default());
        assert!(result.is_none());
    }

    // --- classify_leaf_auto tests ---

    fn build_leaf_classification_executor(rpm_qa_output: &str) -> MockExecutor {
        build_rpm_mock_executor().with_command(
            &format!("rpm -qa --queryformat {}\n", RPM_QA_FORMAT),
            ExecResult {
                stdout: rpm_qa_output.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
    }

    fn make_test_entry(name: &str, arch: &str) -> PackageEntry {
        PackageEntry {
            name: name.to_string(),
            arch: arch.to_string(),
            ..PackageEntry::default()
        }
    }

    #[test]
    fn classify_leaf_auto_uses_canonical_name_arch_identity() {
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "vim.x86_64\nsome-other-pkg.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n vim.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "glibc.x86_64\n".into(),
                    stderr: String::new(),
                },
            );

        let added = vec![
            make_test_entry("vim", "x86_64"),
            make_test_entry("glibc", "x86_64"),
        ];

        let classification = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );

        assert_eq!(
            classification.leaf_packages,
            Some(vec!["vim.x86_64".to_string()])
        );
        assert_eq!(
            classification.auto_packages,
            Some(vec!["glibc.x86_64".to_string()])
        );
        let vim_deps = classification
            .leaf_dep_tree
            .get("vim.x86_64")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(vim_deps.len(), 1);
        assert_eq!(vim_deps[0].as_str().unwrap(), "glibc.x86_64");
        // dnf's resolved requires list every installed provider, so the
        // dnf route establishes no installation: `glibc` is one `vim` may
        // install.
        let one = |id: &str, deps: &[&str]| {
            (id.to_string(), deps.iter().map(|d| d.to_string()).collect())
        };
        assert_eq!(
            classification.dep_closures,
            Some([one("glibc.x86_64", &[]), one("vim.x86_64", &[])].into())
        );
        assert_eq!(
            classification.dep_alternatives,
            Some(
                [
                    one("glibc.x86_64", &[]),
                    one("vim.x86_64", &["glibc.x86_64"])
                ]
                .into()
            )
        );
    }

    #[test]
    fn classify_leaf_auto_falls_back_to_graph_when_userinstalled_has_no_overlap() {
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "unrelated-pkg.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n vim.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "glibc.x86_64\n".into(),
                    stderr: String::new(),
                },
            );

        let added = vec![
            make_test_entry("vim", "x86_64"),
            make_test_entry("glibc", "x86_64"),
        ];

        let classification = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );

        assert_eq!(
            classification.leaf_packages,
            Some(vec!["vim.x86_64".to_string()])
        );
        assert_eq!(
            classification.auto_packages,
            Some(vec!["glibc.x86_64".to_string()])
        );
        assert_eq!(
            classification.leaf_dep_tree,
            serde_json::json!({"vim.x86_64": ["glibc.x86_64"]})
        );
    }

    #[test]
    fn rpm_inspector_marks_leaf_classification_unavailable_on_total_dnf_failure() {
        let exec = build_leaf_classification_executor(
            "\
0:glibc-2.34-100.el9.x86_64
0:vim-9.0.1592-1.el9.x86_64
",
        )
        .with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "dnf not found".into(),
            },
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "dnf not found".into(),
            },
        );

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = &output.section else {
            panic!("expected SectionData::Rpm");
        };

        assert_eq!(rpm.leaf_packages, None);
        assert_eq!(rpm.auto_packages, None);
        assert_eq!(rpm.leaf_dep_tree, serde_json::json!({}));
        assert_eq!(rpm.dep_closures, None);
    }

    #[test]
    fn rpm_inspector_does_not_trust_the_tree_when_file_ownership_fails() {
        // git reaches perl-interpreter only through /usr/bin/perl, which
        // only file ownership answers. With the ownership query failing,
        // the rpm tree would drop that edge yet look complete, so
        // classification falls back to dnf; here dnf fails too, so it is
        // marked unavailable.
        let exec = build_leaf_classification_executor(
            "\
0:git-2.47.3-1.el9.aarch64
0:perl-interpreter-5.32.1-481.el9.aarch64
",
        )
        .with_command(
            &format!("rpm -qa --queryformat {}", RPM_FILE_OWNERSHIP_FORMAT),
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "error: rpmdb open failed".into(),
            },
        )
        .with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                exit_code: 0,
                stdout: "git.aarch64\n".into(),
                stderr: String::new(),
            },
        )
        .with_command(
            &format!(
                "rpm -q --queryformat {} git perl-interpreter",
                RPM_DEPS_FORMAT
            ),
            ExecResult {
                exit_code: 0,
                stdout: "@@git\nR\t/usr/bin/perl\n@@perl-interpreter\n".into(),
                stderr: String::new(),
            },
        )
        .with_command(
            &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
            ExecResult {
                exit_code: 0,
                stdout: "git.aarch64\t8\t2.47.3-1.el9\tgit\n\
                         perl-interpreter.aarch64\t8\t4:5.32.1-481.el9\tperl-interpreter\n"
                    .into(),
                stderr: String::new(),
            },
        );

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = &output.section else {
            panic!("expected SectionData::Rpm");
        };
        assert_eq!(rpm.leaf_packages, None);
        assert_eq!(rpm.leaf_dep_tree, serde_json::json!({}));
        assert!(rpm.file_ownership.is_empty());
    }

    #[test]
    fn rpm_inspector_marks_leaf_classification_unavailable_on_late_repoquery_failure() {
        let exec = build_leaf_classification_executor(
            "\
0:glibc-2.34-100.el9.x86_64
0:vim-9.0.1592-1.el9.x86_64
",
        )
        .with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                exit_code: 0,
                stdout: "vim.x86_64\n".into(),
                stderr: String::new(),
            },
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
            ExecResult {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            },
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n vim.x86_64",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "repoquery failed".into(),
            },
        );

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = &output.section else {
            panic!("expected SectionData::Rpm");
        };

        assert_eq!(rpm.leaf_packages, None);
        assert_eq!(rpm.auto_packages, None);
        assert_eq!(rpm.leaf_dep_tree, serde_json::json!({}));
    }

    #[test]
    fn classify_leaf_auto_keeps_multiarch_packages_distinct() {
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "openssl.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n openssl.i686",
                ExecResult {
                    exit_code: 0,
                    stdout: "glibc.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n openssl.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                },
            );

        let added = vec![
            make_test_entry("openssl", "x86_64"),
            make_test_entry("openssl", "i686"),
            make_test_entry("glibc", "x86_64"),
        ];

        let classification = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );

        assert_eq!(
            classification.leaf_packages,
            Some(vec!["openssl.x86_64".to_string()])
        );
        assert_eq!(
            classification.auto_packages,
            Some(vec!["glibc.x86_64".to_string(), "openssl.i686".to_string()])
        );
        assert_eq!(
            classification.leaf_dep_tree,
            serde_json::json!({"openssl.x86_64": []})
        );
    }

    // --- classify_deps_dnf tests ---

    #[test]
    fn classify_deps_dnf_builds_arch_aware_graph() {
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n vim.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "glibc.x86_64\nncurses.x86_64\n".into(),
                    stderr: String::new(),
                },
            );

        let added_names: HashSet<String> = ["vim.x86_64", "glibc.x86_64"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let deps = classify_deps_dnf(&exec, LocalDnf::default(), &added_names)
            .expect("graph should be available");
        assert!(deps.get("vim.x86_64").unwrap().contains("glibc.x86_64"));
        assert!(!deps.get("vim.x86_64").unwrap().contains("ncurses.x86_64"));
    }

    #[test]
    fn classify_deps_dnf_returns_none_on_failure() {
        let exec = MockExecutor::new().with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "dnf not found".into(),
            },
        );

        let added_names: HashSet<String> = ["vim.x86_64", "glibc.x86_64"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let deps = classify_deps_dnf(&exec, LocalDnf::default(), &added_names);
        assert!(deps.is_none());
    }

    #[test]
    fn query_user_installed_skips_blank_lines() {
        let exec = MockExecutor::new().with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                exit_code: 0,
                stdout: "\nvim.x86_64\n\nhtop.noarch\n\n".into(),
                stderr: String::new(),
            },
        );
        let result = query_user_installed(&exec, LocalDnf::default());
        assert!(result.is_some());
        let names = result.unwrap();
        assert_eq!(names.len(), 2);
        assert!(names.contains("vim.x86_64"));
        assert!(names.contains("htop.noarch"));
    }

    #[test]
    fn test_classify_leaf_auto_does_not_handle_baseline_suppression() {
        // After the refactor, classify_leaf_auto no longer takes a baseline
        // parameter and does not suppress baseline-present packages.
        // Baseline suppression is handled at the inspector level.
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "vim.x86_64\nkernel.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
                ExecResult { exit_code: 0, stdout: "".into(), stderr: String::new() },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n kernel.x86_64",
                ExecResult { exit_code: 0, stdout: "".into(), stderr: String::new() },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n vim.x86_64",
                ExecResult { exit_code: 0, stdout: "glibc.x86_64\n".into(), stderr: String::new() },
            );

        let added = vec![
            make_test_entry("vim", "x86_64"),
            make_test_entry("kernel", "x86_64"),
            make_test_entry("glibc", "x86_64"),
        ];

        let classification = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );

        // Both vim and kernel stay in leaf (empty baseline — no suppression)
        let mut expected_leaf = vec!["kernel.x86_64".to_string(), "vim.x86_64".to_string()];
        expected_leaf.sort();
        assert_eq!(classification.leaf_packages, Some(expected_leaf));
        assert_eq!(
            classification.auto_packages,
            Some(vec!["glibc.x86_64".to_string()])
        );
    }

    #[test]
    fn test_baseline_suppressed_includes_auto_packages() {
        use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};

        // Scenario:
        // - vim.x86_64 is user-installed (leaf)
        // - glibc.x86_64 is a dependency (auto)
        // - kernel.x86_64 is user-installed (leaf)
        // - baseline contains kernel AND glibc
        // Result: baseline_suppressed should contain BOTH kernel.x86_64
        //         AND glibc.x86_64 (not just kernel, which is the only
        //         one in the leaf set)
        let exec = build_leaf_classification_executor(
            "\
0:vim-9.0.1592-1.el9.x86_64
0:kernel-5.14.0-503.el9.x86_64
0:glibc-2.34-100.el9.x86_64
",
        )
        .with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                exit_code: 0,
                stdout: "vim.x86_64\nkernel.x86_64\n".into(),
                stderr: String::new(),
            },
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
            ExecResult { exit_code: 0, stdout: "".into(), stderr: String::new() },
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n kernel.x86_64",
            ExecResult { exit_code: 0, stdout: "".into(), stderr: String::new() },
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n vim.x86_64",
            ExecResult { exit_code: 0, stdout: "glibc.x86_64\n".into(), stderr: String::new() },
        );

        let mut baseline_packages = HashMap::new();
        baseline_packages.insert(
            "kernel.x86_64".into(),
            BaselinePackageEntry {
                name: "kernel".into(),
                arch: "x86_64".into(),
                version: "5.14.0".into(),
                release: "362.el9".into(),
                epoch: Some("0".into()),
            },
        );
        baseline_packages.insert(
            "glibc.x86_64".into(),
            BaselinePackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                version: "2.34".into(),
                release: "100.el9".into(),
                epoch: Some("0".into()),
            },
        );

        let baseline_data = BaselineData {
            image_digest: "sha256:abc123".into(),
            packages: baseline_packages,
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: Some(&baseline_data),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = &output.section else {
            panic!("expected SectionData::Rpm");
        };

        // Both kernel (leaf) AND glibc (auto) should be in baseline_suppressed
        let suppressed = rpm
            .baseline_suppressed
            .as_ref()
            .expect("baseline_suppressed should be Some");
        assert!(
            suppressed.contains(&"kernel.x86_64".to_string()),
            "baseline_suppressed should include leaf package kernel.x86_64"
        );
        assert!(
            suppressed.contains(&"glibc.x86_64".to_string()),
            "baseline_suppressed should include auto package glibc.x86_64"
        );
        assert_eq!(
            suppressed.len(),
            2,
            "exactly kernel + glibc should be suppressed"
        );
    }

    #[test]
    fn test_baseline_suppressed_survives_degraded_leaf_classification() {
        use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};

        // Scenario:
        // - dnf --userinstalled fails (leaf classification unavailable)
        // - dnf repoquery --requires also fails (full dnf failure)
        // - baseline data IS available
        // - Some packages are in the baseline
        // Result: leaf_packages is None, BUT baseline_suppressed is Some([...])
        let exec = build_leaf_classification_executor(
            "\
0:glibc-2.34-100.el9.x86_64
0:vim-9.0.1592-1.el9.x86_64
",
        )
        .with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "dnf not found".into(),
            },
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "dnf not found".into(),
            },
        );

        let mut baseline_packages = HashMap::new();
        baseline_packages.insert(
            "glibc.x86_64".into(),
            BaselinePackageEntry {
                name: "glibc".into(),
                arch: "x86_64".into(),
                version: "2.34".into(),
                release: "100.el9".into(),
                epoch: Some("0".into()),
            },
        );

        let baseline_data = BaselineData {
            image_digest: "sha256:abc123".into(),
            packages: baseline_packages,
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: Some(&baseline_data),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = &output.section else {
            panic!("expected SectionData::Rpm");
        };

        // Leaf classification degraded
        assert_eq!(
            rpm.leaf_packages, None,
            "leaf_packages should be None on dnf failure"
        );
        assert_eq!(
            rpm.auto_packages, None,
            "auto_packages should be None on dnf failure"
        );

        // But baseline_suppressed survives
        let suppressed = rpm
            .baseline_suppressed
            .as_ref()
            .expect("baseline_suppressed should be Some even when leaf classification fails");
        assert!(
            suppressed.contains(&"glibc.x86_64".to_string()),
            "glibc.x86_64 should be in baseline_suppressed"
        );
    }

    #[test]
    fn test_no_baseline_means_no_suppression() {
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "vim.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
                ExecResult { exit_code: 0, stdout: "".into(), stderr: String::new() },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n vim.x86_64",
                ExecResult { exit_code: 0, stdout: "glibc.x86_64\n".into(), stderr: String::new() },
            );

        let added = vec![
            make_test_entry("vim", "x86_64"),
            make_test_entry("glibc", "x86_64"),
        ];

        // No baseline provided — auto includes all non-leaf added packages
        let classification = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );
        assert_eq!(
            classification.leaf_packages,
            Some(vec!["vim.x86_64".to_string()])
        );
        assert_eq!(
            classification.auto_packages,
            Some(vec!["glibc.x86_64".to_string()])
        );
    }

    #[test]
    fn classify_leaf_auto_baseline_removes_auto_and_dep_tree_entries() {
        // Scenario: vim is leaf, glibc + ncurses are auto deps of vim,
        // but glibc is in the baseline. After filtering:
        // - auto_packages should NOT contain glibc
        // - dep tree for vim should NOT list glibc
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "vim.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
                ExecResult { exit_code: 0, stdout: "".into(), stderr: String::new() },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n ncurses.x86_64",
                ExecResult { exit_code: 0, stdout: "".into(), stderr: String::new() },
            )
            .with_command(
                "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n vim.x86_64",
                ExecResult {
                    exit_code: 0,
                    stdout: "glibc.x86_64\nncurses.x86_64\n".into(),
                    stderr: String::new(),
                },
            );

        let added = vec![
            make_test_entry("vim", "x86_64"),
            make_test_entry("glibc", "x86_64"),
            make_test_entry("ncurses", "x86_64"),
        ];

        let baseline: HashSet<String> = ["glibc.x86_64"].iter().map(|s| s.to_string()).collect();
        let classification =
            classify_leaf_auto(&exec, LocalDnf::default(), &added, &baseline, Some(&[]));

        assert_eq!(
            classification.leaf_packages,
            Some(vec!["vim.x86_64".to_string()])
        );
        // glibc filtered out by baseline — only ncurses remains
        assert_eq!(
            classification.auto_packages,
            Some(vec!["ncurses.x86_64".to_string()])
        );
        // dep tree for vim should only include ncurses (glibc excluded)
        assert_eq!(
            classification.leaf_dep_tree,
            serde_json::json!({"vim.x86_64": ["ncurses.x86_64"]})
        );
    }

    #[test]
    fn test_baseline_package_names_use_plain_rpm_names() {
        use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};

        // Build baseline with canonical name.arch keys but plain names in entries
        let mut baseline_packages = HashMap::new();
        baseline_packages.insert(
            "firewalld.x86_64".into(),
            BaselinePackageEntry {
                name: "firewalld".into(),
                epoch: Some("0".into()),
                version: "1.3.4".into(),
                release: "1.el9".into(),
                arch: "x86_64".into(),
            },
        );
        baseline_packages.insert(
            "systemd.x86_64".into(),
            BaselinePackageEntry {
                name: "systemd".into(),
                epoch: Some("0".into()),
                version: "252.32".into(),
                release: "1.el9".into(),
                arch: "x86_64".into(),
            },
        );

        let baseline_data = BaselineData {
            image_digest: "sha256:test".into(),
            packages: baseline_packages,
            extracted_at: "2026-05-19T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        };

        let exec = build_rpm_mock_executor();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: Some(&baseline_data),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = &output.section else {
            panic!("expected SectionData::Rpm");
        };

        // baseline_package_names should contain plain package names, not name.arch
        let baseline_names = rpm
            .baseline_package_names
            .as_ref()
            .expect("baseline_package_names should be Some");

        assert!(
            baseline_names.contains(&"firewalld".to_string()),
            "baseline_package_names should contain plain name 'firewalld'"
        );
        assert!(
            baseline_names.contains(&"systemd".to_string()),
            "baseline_package_names should contain plain name 'systemd'"
        );
        assert!(
            !baseline_names.iter().any(|name| name.contains('.')),
            "baseline_package_names should not contain any names with arch suffix (name.arch)"
        );
    }

    // --- query_file_ownership sentinel format tests ---

    #[test]
    fn test_query_file_ownership_sentinel_format_multi_file_packages() {
        // Verify the sentinel format parser handles multi-file packages,
        // single-file packages, and packages with only non-/etc paths.
        let sentinel_output = "\
@@setup
/etc/bashrc
/etc/profile
/etc/hosts
/etc/services
/usr/share/doc/setup/README
@@httpd
/etc/httpd/conf/httpd.conf
/etc/httpd/conf.d/ssl.conf
/usr/sbin/httpd
/usr/lib64/httpd/modules/mod_ssl.so
@@tzdata
/usr/share/zoneinfo/UTC
";
        let exec = MockExecutor::new().with_command(
            &format!("rpm -qa --queryformat {}", RPM_FILE_OWNERSHIP_FORMAT),
            ExecResult {
                stdout: sentinel_output.into(),
                exit_code: 0,
                ..Default::default()
            },
        );

        let inspector = RpmInspector::new();
        let entries = inspector
            .query_file_ownership(&exec)
            .expect("query succeeds");

        assert_eq!(entries.len(), 3, "should have 3 packages");

        let setup = entries.iter().find(|e| e.package_name == "setup");
        assert!(setup.is_some(), "setup package should exist");
        let setup_paths = &setup.unwrap().paths;
        assert_eq!(setup_paths.len(), 5, "setup should own 5 files");
        assert!(setup_paths.contains(&"/etc/bashrc".to_string()));
        assert!(setup_paths.contains(&"/etc/profile".to_string()));
        assert!(setup_paths.contains(&"/etc/hosts".to_string()));
        assert!(setup_paths.contains(&"/etc/services".to_string()));
        assert!(setup_paths.contains(&"/usr/share/doc/setup/README".to_string()));

        let httpd = entries.iter().find(|e| e.package_name == "httpd");
        assert!(httpd.is_some(), "httpd package should exist");
        let httpd_paths = &httpd.unwrap().paths;
        assert_eq!(httpd_paths.len(), 4, "httpd should own 4 files");
        assert!(httpd_paths.contains(&"/etc/httpd/conf/httpd.conf".to_string()));
        assert!(httpd_paths.contains(&"/etc/httpd/conf.d/ssl.conf".to_string()));

        let tzdata = entries.iter().find(|e| e.package_name == "tzdata");
        assert!(tzdata.is_some(), "tzdata package should exist");
        assert_eq!(tzdata.unwrap().paths.len(), 1, "tzdata should own 1 file");
    }

    #[test]
    fn test_query_file_ownership_empty_output() {
        let exec = MockExecutor::new().with_command(
            &format!("rpm -qa --queryformat {}", RPM_FILE_OWNERSHIP_FORMAT),
            ExecResult {
                stdout: "".into(),
                exit_code: 0,
                ..Default::default()
            },
        );

        let inspector = RpmInspector::new();
        let entries = inspector
            .query_file_ownership(&exec)
            .expect("query succeeds");
        assert!(entries.is_empty(), "empty output should produce no entries");
    }

    #[test]
    fn test_query_file_ownership_command_failure() {
        let exec = MockExecutor::new().with_command(
            &format!("rpm -qa --queryformat {}", RPM_FILE_OWNERSHIP_FORMAT),
            ExecResult {
                exit_code: 1,
                stderr: "rpm: command failed".into(),
                ..Default::default()
            },
        );

        let inspector = RpmInspector::new();
        let entries = inspector.query_file_ownership(&exec);
        assert!(
            entries.is_none(),
            "a failed query must not read as owning nothing"
        );
    }

    // --- progress event tests ---

    #[test]
    fn test_rpm_inspector_emits_progress_events() {
        let exec = build_rpm_mock_executor();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let progress = VecProgress::new();
        RpmInspector::new().inspect(&ctx, &progress).unwrap();

        let events = progress.events();

        // Verify all 7 steps started in order
        let step_ids: Vec<&StepId> = events
            .iter()
            .filter_map(|e| match e {
                ProgressEvent::StepStarted { step, .. } => Some(step),
                _ => None,
            })
            .collect();

        assert_eq!(
            step_ids,
            &[
                &StepId::QueryingPackages,
                &StepId::ClassifyingPackages,
                &StepId::ResolvingSourceRepos,
                &StepId::MappingFileOwnership,
                &StepId::ResolvingDepTree,
                &StepId::RefreshingRepoMetadata,
                &StepId::VerifyingIntegrity,
            ]
        );

        // Verify all 7 steps finished
        let finished_ids: Vec<&StepId> = events
            .iter()
            .filter_map(|e| match e {
                ProgressEvent::StepFinished { step, .. } => Some(step),
                _ => None,
            })
            .collect();
        assert_eq!(finished_ids.len(), 7);

        // Verify PackagesFound metric emitted
        assert!(events.iter().any(|e| matches!(
            e,
            ProgressEvent::Metric {
                kind: MetricKind::PackagesFound,
                ..
            }
        )));

        // Verify ReposMapped metric emitted
        assert!(events.iter().any(|e| matches!(
            e,
            ProgressEvent::Metric {
                kind: MetricKind::ReposMapped,
                ..
            }
        )));
    }

    #[test]
    fn test_rpm_degraded_dep_tree_emits_degraded_step() {
        // Build mock where dnf repoquery --userinstalled fails (exit code 1)
        // AND dnf repoquery --requires also fails — this causes
        // classify_leaf_auto to return leaf_packages: None.
        let exec = build_leaf_classification_executor(
            "\
0:glibc-2.34-100.el9.x86_64
0:vim-9.0.1592-1.el9.x86_64
",
        )
        .with_command(
            "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "dnf not found".into(),
            },
        )
        .with_command(
            "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n glibc.x86_64",
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "dnf not found".into(),
            },
        );

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let progress = VecProgress::new();
        RpmInspector::new().inspect(&ctx, &progress).unwrap();

        let events = progress.events();
        assert!(
            events.iter().any(|e| matches!(
                e,
                ProgressEvent::StepFinished {
                    step: StepId::ResolvingDepTree,
                    outcome: StepOutcome::Degraded { .. },
                    ..
                }
            )),
            "dep tree step should emit Degraded outcome when leaf classification is unavailable"
        );
    }

    // -----------------------------------------------------------------------
    // classify_deps_rpm tests
    // -----------------------------------------------------------------------

    /// Every leaf and auto package gets its closure, from the rpm route's
    /// direct edges walked transitively: `daemon` needs `helper`, which
    /// needs `libhelper`, and none is a leaf; the leaf `tool` needs the
    /// leaf `app`. A closure leaves its package out and keeps a leaf it
    /// reaches, so `tool`'s names `app`. The leaf tree keeps auto packages
    /// only, so `app` is in no entry of it, and `daemon`, which no leaf
    /// needs, is in no leaf's.
    #[test]
    fn classify_leaf_auto_records_every_packages_closure() {
        let sentinel_output = "\
@@app
@@daemon
R\thelper
@@helper
R\tlibhelper.so.1()(64bit)
@@libhelper
@@tool
R\tapp
";
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "app.x86_64\ntool.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!(
                    "rpm -q --queryformat {} app daemon helper libhelper tool",
                    RPM_DEPS_FORMAT
                ),
                ExecResult {
                    exit_code: 0,
                    stdout: sentinel_output.into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "app.x86_64\t0\t\tapp\n\
                             helper.x86_64\t0\t\thelper\n\
                             libhelper.x86_64\t0\t\tlibhelper.so.1()(64bit)\n"
                        .into(),
                    stderr: String::new(),
                },
            );
        let added: Vec<PackageEntry> = ["app", "daemon", "helper", "libhelper", "tool"]
            .iter()
            .map(|name| make_test_entry(name, "x86_64"))
            .collect();

        let classification = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );

        assert_eq!(
            classification.leaf_packages,
            Some(vec!["app.x86_64".into(), "tool.x86_64".into()])
        );
        assert_eq!(
            classification.leaf_dep_tree,
            serde_json::json!({"app.x86_64": [], "tool.x86_64": []})
        );
        let closures = classification
            .dep_closures
            .expect("an authoritative classification records the closures");
        let expected: BTreeMap<String, Vec<String>> = [
            ("app.x86_64", vec![]),
            ("daemon.x86_64", vec!["helper.x86_64", "libhelper.x86_64"]),
            ("helper.x86_64", vec!["libhelper.x86_64"]),
            ("libhelper.x86_64", vec![]),
            ("tool.x86_64", vec!["app.x86_64"]),
        ]
        .into_iter()
        .map(|(id, deps)| (id.into(), deps.into_iter().map(String::from).collect()))
        .collect();
        assert_eq!(closures, expected);
    }

    #[test]
    fn classify_deps_rpm_builds_arch_aware_graph() {
        // vim depends on glibc (via libc.so.6 capability).
        // glibc has no deps in added set.
        //
        // Batched query: `rpm -q --queryformat <sentinel> glibc vim`
        // (sorted alphabetically by name).
        let sentinel_output = "\
@@glibc
R\trpmlib(CompressedFileNames) <= 3.0.4-1
R\t/sbin/ldconfig
R\tbasesystem
@@vim
R\tlibc.so.6()(64bit)
R\tlibncurses.so.6()(64bit)
R\trpmlib(PayloadIsZstd) <= 5.4.18-1
R\t/usr/bin/sh
";
        let exec = MockExecutor::new()
            .with_command(
                &format!("rpm -q --queryformat {} glibc vim", RPM_DEPS_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: sentinel_output.into(),
                    stderr: String::new(),
                },
            )
            // Provides index. glibc.i686 provides only the 32-bit soname and
            // is not in the added set; it must not be credited for vim.
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "basesystem.noarch\t0\t\tbasesystem\n\
                             glibc.x86_64\t0\t\tglibc(x86-64)\n\
                             glibc.x86_64\t0\t\tlibc.so.6()(64bit)\n\
                             glibc.i686\t0\t\tlibc.so.6\n\
                             ncurses-libs.x86_64\t0\t\tlibncurses.so.6()(64bit)\n\
                             vim.x86_64\t0\t\tvim(x86-64)\n"
                        .into(),
                    stderr: String::new(),
                },
            );

        let added_ids: HashSet<String> = ["vim.x86_64", "glibc.x86_64"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let deps = classify_deps_rpm(&exec, &added_ids, Some(&[]))
            .expect("graph should be available")
            .depends_on;
        // vim depends on glibc (via libc.so.6()(64bit) → glibc.x86_64).
        assert!(deps.get("vim.x86_64").unwrap().contains("glibc.x86_64"));
        assert!(!deps.get("vim.x86_64").unwrap().contains("glibc.i686"));
        // ncurses-libs is not in added_ids, so it should not appear.
        assert!(
            !deps
                .get("vim.x86_64")
                .unwrap()
                .iter()
                .any(|d| d.contains("ncurses"))
        );
        // glibc has no deps in the added set (basesystem is not in added_ids).
        assert!(deps.get("glibc.x86_64").unwrap().is_empty());
    }

    #[test]
    fn classify_deps_rpm_maps_each_capability_to_its_own_provider() {
        // Three unrelated packages whose requirements all land in one
        // provider-resolution batch. Each capability has a different
        // provider, and each package must depend only on the provider of
        // its own capability.
        let exec = MockExecutor::new()
            .with_command(
                &format!(
                    "rpm -q --queryformat {} glibc nginx-core openssl-libs pcre2 tree wget",
                    RPM_DEPS_FORMAT
                ),
                ExecResult {
                    exit_code: 0,
                    stdout: "\
@@glibc
@@nginx-core
R\tlibpcre2-8.so.0()(64bit)
@@openssl-libs
@@pcre2
@@tree
R\tlibc.so.6()(64bit)
@@wget
R\tlibssl.so.3()(64bit)
"
                    .into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "glibc.aarch64\t0\t\tlibc.so.6()(64bit)\n\
                             pcre2.aarch64\t0\t\tlibpcre2-8.so.0()(64bit)\n\
                             openssl-libs.aarch64\t0\t\tlibssl.so.3()(64bit)\n"
                        .into(),
                    stderr: String::new(),
                },
            );

        let added_ids: HashSet<String> = [
            "glibc.aarch64",
            "nginx-core.aarch64",
            "openssl-libs.aarch64",
            "pcre2.aarch64",
            "tree.aarch64",
            "wget.aarch64",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let deps = classify_deps_rpm(&exec, &added_ids, Some(&[]))
            .expect("graph should be available")
            .depends_on;

        let only = |id: &str| -> HashSet<String> { [id.to_string()].into_iter().collect() };
        assert_eq!(deps["tree.aarch64"], only("glibc.aarch64"));
        assert_eq!(deps["wget.aarch64"], only("openssl-libs.aarch64"));
        assert_eq!(deps["nginx-core.aarch64"], only("pcre2.aarch64"));
    }

    /// A capability several installed packages provide establishes no
    /// installation: `app` requires `transport`, which the base image's
    /// `base-provider` and the added `alternate` both provide, so dnf
    /// installs no `alternate` for it; and `mta`, which the added `postfix`
    /// and `sendmail` both provide, so dnf picks one. Those are
    /// alternatives. `app` also requires `libsole.so`, which only the added
    /// `sole` provides, so `sole` and the `helper` it requires are in its
    /// closure. The leaf tree keeps every auto package of both.
    #[test]
    fn classify_leaf_auto_keeps_competing_providers_out_of_the_closure() {
        let sentinel_output = "\
@@alternate
@@app
R\ttransport
R\tmta
R\tlibsole.so
@@helper
@@postfix
@@sendmail
@@sole
R\thelper
";
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "alternate.x86_64\napp.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!(
                    "rpm -q --queryformat {} alternate app helper postfix sendmail sole",
                    RPM_DEPS_FORMAT
                ),
                ExecResult {
                    exit_code: 0,
                    stdout: sentinel_output.into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "base-provider.x86_64\t0\t\ttransport\n\
                             alternate.x86_64\t0\t\ttransport\n\
                             postfix.x86_64\t0\t\tmta\n\
                             sendmail.x86_64\t0\t\tmta\n\
                             sole.x86_64\t0\t\tlibsole.so\n\
                             helper.x86_64\t0\t\thelper\n"
                        .into(),
                    stderr: String::new(),
                },
            );
        let added: Vec<PackageEntry> =
            ["alternate", "app", "helper", "postfix", "sendmail", "sole"]
                .iter()
                .map(|name| make_test_entry(name, "x86_64"))
                .collect();

        let classification = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );

        let entry = |map: Option<&BTreeMap<String, Vec<String>>>, id: &str| -> Vec<String> {
            map.and_then(|m| m.get(id))
                .cloned()
                .expect("an entry for every package")
        };
        let closures = classification.dep_closures.as_ref();
        let alternatives = classification.dep_alternatives.as_ref();
        assert_eq!(
            entry(closures, "app.x86_64"),
            ["helper.x86_64", "sole.x86_64"]
        );
        assert_eq!(
            entry(alternatives, "app.x86_64"),
            ["alternate.x86_64", "postfix.x86_64", "sendmail.x86_64"]
        );
        assert_eq!(entry(closures, "sole.x86_64"), ["helper.x86_64"]);
        assert!(entry(alternatives, "sole.x86_64").is_empty());
        assert_eq!(
            classification.leaf_dep_tree,
            serde_json::json!({
                "alternate.x86_64": [],
                "app.x86_64": ["helper.x86_64", "postfix.x86_64", "sendmail.x86_64", "sole.x86_64"],
            })
        );
    }

    /// The leaf tree records what the leaf pulled in on the host, as it
    /// did before the possible closures existed: `app` requires
    /// `(primary or helper)`, and on the host the first operand present
    /// satisfied it, so only `primary` is in the tree. Its other
    /// requirement nests deeper than the parser reads, so `app` may pull in
    /// every added package (`dep_alternatives`); the tree records none of
    /// that. The Containerfile routes a disabled-repo package on the tree
    /// alone, so it never names `helper` or `support` for `app`.
    #[test]
    fn classify_leaf_auto_builds_the_leaf_tree_on_what_held() {
        let nested = format!("{}support{}", "(bash and ".repeat(17), ")".repeat(17));
        let sentinel_output =
            format!("@@app\nR\t(primary or helper)\nR\t{nested}\n@@helper\n@@primary\n@@support\n");
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "app.x86_64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!(
                    "rpm -q --queryformat {} app helper primary support",
                    RPM_DEPS_FORMAT
                ),
                ExecResult {
                    exit_code: 0,
                    stdout: sentinel_output,
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "bash.x86_64\t0\t\tbash\n\
                             primary.x86_64\t0\t\tprimary\n\
                             helper.x86_64\t0\t\thelper\n\
                             support.x86_64\t0\t\tsupport\n"
                        .into(),
                    stderr: String::new(),
                },
            );
        let added: Vec<PackageEntry> = ["app", "helper", "primary", "support"]
            .iter()
            .map(|name| make_test_entry(name, "x86_64"))
            .collect();

        let classification = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );

        assert_eq!(
            classification.leaf_dep_tree,
            serde_json::json!({"app.x86_64": ["primary.x86_64"]})
        );
        assert_eq!(
            classification
                .dep_alternatives
                .as_ref()
                .and_then(|alts| alts.get("app.x86_64"))
                .cloned(),
            Some(vec![
                "helper.x86_64".to_owned(),
                "primary.x86_64".to_owned(),
                "support.x86_64".to_owned(),
            ])
        );
    }

    #[test]
    fn classify_leaf_auto_gives_disjoint_leaves_disjoint_closures() {
        // tree needs libacl; nginx-core needs pcre2. Neither leaf's closure
        // may contain the other leaf's dependency.
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: "tree.aarch64\nnginx-core.aarch64\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!(
                    "rpm -q --queryformat {} libacl nginx-core pcre2 tree",
                    RPM_DEPS_FORMAT
                ),
                ExecResult {
                    exit_code: 0,
                    stdout: "\
@@libacl
@@nginx-core
R\tlibpcre2-8.so.0()(64bit)
@@pcre2
@@tree
R\tlibacl.so.1()(64bit)
"
                    .into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "libacl.aarch64\t0\t\tlibacl.so.1()(64bit)\n\
                             pcre2.aarch64\t0\t\tlibpcre2-8.so.0()(64bit)\n"
                        .into(),
                    stderr: String::new(),
                },
            );

        let added = vec![
            make_test_entry("tree", "aarch64"),
            make_test_entry("nginx-core", "aarch64"),
            make_test_entry("libacl", "aarch64"),
            make_test_entry("pcre2", "aarch64"),
        ];
        let result = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );
        let tree = result.leaf_dep_tree.as_object().expect("dep tree object");
        let closure = |leaf: &str| -> Vec<String> {
            serde_json::from_value(tree[leaf].clone()).expect("closure is a string list")
        };
        assert_eq!(closure("tree.aarch64"), vec!["libacl.aarch64"]);
        assert_eq!(closure("nginx-core.aarch64"), vec!["pcre2.aarch64"]);
    }

    /// The two-field provides index the collector queried before
    /// `%{PROVIDEFLAGS}` and `%{PROVIDEVERSION}` were added (up to and
    /// including `1be5bd44`).
    const LEGACY_PROVIDES_INDEX_FORMAT: &str = "[%{=NAME}.%{=ARCH}\\t%{PROVIDENAME}\\n]";

    /// Mock the two rpm queries behind the dependency graph, and a
    /// `--userinstalled` answer naming the leaves.
    ///
    /// The provides index is also answered in its legacy two-field form,
    /// derived from `index_stdout`, so that these fixtures run against an
    /// older collector fail on the edges it gets wrong, not on an unknown
    /// mock command (exit 127) sending it to the dnf fallback. It is
    /// registered last, so it wins where the two keys are the same, as they
    /// are in a tree whose current constant is still the legacy one.
    fn dep_graph_executor(
        names: &str,
        deps_stdout: &str,
        index_stdout: &str,
        userinstalled: &str,
    ) -> MockExecutor {
        let legacy_index: String = index_stdout
            .lines()
            .filter_map(|line| {
                let mut fields = line.splitn(4, '\t');
                let id = fields.next()?;
                let cap = fields.nth(2)?;
                Some(format!("{id}\t{cap}\n"))
            })
            .collect();
        MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 0,
                    stdout: userinstalled.into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -q --queryformat {} {}", RPM_DEPS_FORMAT, names),
                ExecResult {
                    exit_code: 0,
                    stdout: deps_stdout.into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: index_stdout.into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", LEGACY_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: legacy_index,
                    stderr: String::new(),
                },
            )
    }

    fn ownership(package_name: &str, paths: &[&str]) -> FileOwnershipEntry {
        FileOwnershipEntry {
            package_name: package_name.into(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
        }
    }

    fn ids(list: &[&str]) -> HashSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn closure(result: &LeafClassification, leaf: &str) -> Vec<String> {
        let tree = result.leaf_dep_tree.as_object().expect("dep tree object");
        serde_json::from_value(tree[leaf].clone()).expect("closure is a string list")
    }

    #[test]
    fn classify_deps_rpm_resolves_file_requirements_to_their_owners() {
        // Requirement forms measured on RHEL 9.8: git needs /usr/bin/perl,
        // httpd needs /etc/mime.types. Neither path is in any package's
        // provides; only file ownership answers them. bash provides
        // /bin/sh explicitly. A legacy /sbin path matches the /usr form
        // the owner records, and a path with a space stays whole.
        let exec = dep_graph_executor(
            "bash fonts git httpd liberation-sans-fonts mailcap perl-interpreter procps-ng",
            "\
@@bash
@@fonts
R\t/usr/share/fonts/Liberation Sans/LiberationSans.ttf
@@git
R\t/usr/bin/perl
R\t/bin/sh
@@httpd
R\t/etc/mime.types
R\t/sbin/sysctl
@@mailcap
@@perl-interpreter
@@procps-ng
",
            "bash.aarch64\t0\t\tbash\n\
             bash.aarch64\t0\t\t/bin/sh\n\
             git.aarch64\t0\t\tgit\n\
             httpd.aarch64\t0\t\thttpd\n\
             mailcap.noarch\t0\t\tmailcap\n\
             perl-interpreter.aarch64\t0\t\tperl-interpreter\n\
             procps-ng.aarch64\t0\t\tprocps-ng\n\
             liberation-sans-fonts.noarch\t0\t\tliberation-sans-fonts\n",
            "",
        );
        let owners = [
            ownership("perl-interpreter", &["/usr/bin/perl"]),
            ownership("mailcap", &["/etc/mime.types"]),
            ownership("bash", &["/usr/bin/bash", "/usr/bin/sh"]),
            ownership("procps-ng", &["/usr/sbin/sysctl"]),
            ownership(
                "liberation-sans-fonts",
                &["/usr/share/fonts/Liberation Sans/LiberationSans.ttf"],
            ),
        ];
        let added = ids(&[
            "bash.aarch64",
            "fonts.aarch64",
            "git.aarch64",
            "httpd.aarch64",
            "mailcap.noarch",
            "perl-interpreter.aarch64",
            "procps-ng.aarch64",
            "liberation-sans-fonts.noarch",
        ]);
        let deps = classify_deps_rpm(&exec, &added, Some(&owners))
            .expect("graph should be available")
            .depends_on;
        assert_eq!(
            deps["git.aarch64"],
            ids(&["perl-interpreter.aarch64", "bash.aarch64"])
        );
        assert_eq!(
            deps["httpd.aarch64"],
            ids(&["mailcap.noarch", "procps-ng.aarch64"])
        );
        assert_eq!(
            deps["fonts.aarch64"],
            ids(&["liberation-sans-fonts.noarch"])
        );
    }

    #[test]
    fn classify_leaf_auto_follows_recommends_and_file_requirements_per_leaf() {
        // httpd Recommends mod_http2 (dnf installs it on rhel-bootc 9.8 and
        // 10.2), mod_http2 needs libnghttp2, and httpd needs mailcap
        // through /etc/mime.types. git needs perl-interpreter through
        // /usr/bin/perl. The two leaves' closures stay disjoint.
        let exec = dep_graph_executor(
            "git httpd libnghttp2 mailcap mod_http2 perl-interpreter",
            "\
@@git
R\t/usr/bin/perl
@@httpd
R\t/etc/mime.types
W\tmod_http2
@@libnghttp2
@@mailcap
@@mod_http2
R\tlibnghttp2.so.14()(64bit)
@@perl-interpreter
",
            "git.aarch64\t0\t\tgit\n\
             httpd.aarch64\t0\t\thttpd\n\
             libnghttp2.aarch64\t0\t\tlibnghttp2.so.14()(64bit)\n\
             mailcap.noarch\t0\t\tmailcap\n\
             mod_http2.aarch64\t0\t\tmod_http2\n\
             perl-interpreter.aarch64\t0\t\tperl-interpreter\n",
            "git.aarch64\nhttpd.aarch64\n",
        );
        let owners = [
            ownership("perl-interpreter", &["/usr/bin/perl"]),
            ownership("mailcap", &["/etc/mime.types"]),
        ];
        let added: Vec<PackageEntry> = [
            ("git", "aarch64"),
            ("httpd", "aarch64"),
            ("libnghttp2", "aarch64"),
            ("mailcap", "noarch"),
            ("mod_http2", "aarch64"),
            ("perl-interpreter", "aarch64"),
        ]
        .iter()
        .map(|(n, a)| make_test_entry(n, a))
        .collect();

        let result = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&owners),
        );
        assert_eq!(
            closure(&result, "git.aarch64"),
            vec!["perl-interpreter.aarch64"]
        );
        assert_eq!(
            closure(&result, "httpd.aarch64"),
            vec!["libnghttp2.aarch64", "mailcap.noarch", "mod_http2.aarch64"]
        );
        // dnf skips a Recommends it cannot install, so mod_http2, and
        // what it brings, are possible only: never in the closure a plain
        // unit command rests on.
        assert_eq!(
            result.dep_closures.as_ref().expect("closures")["httpd.aarch64"],
            vec!["mailcap.noarch"]
        );
        assert_eq!(
            result.dep_alternatives.as_ref().expect("alternatives")["httpd.aarch64"],
            vec!["libnghttp2.aarch64", "mod_http2.aarch64"]
        );
    }

    #[test]
    fn classify_deps_rpm_follows_supplements_in_reverse() {
        // glibc-langpack-en carries a rich Supplements of this form: it is
        // pulled in when glibc (base image, not added) and one of the
        // langpacks are installed. The edge runs from the langpack to it.
        // tuned-profiles-foo supplements a capability nothing installed
        // provides, so nothing pulls it in.
        let exec = dep_graph_executor(
            "glibc-langpack-en langpacks-en tuned-profiles-foo",
            "\
@@glibc-langpack-en
S\t(glibc and (langpacks-en or langpacks-core-en))
@@langpacks-en
@@tuned-profiles-foo
S\tfoo-hardware
",
            "glibc.aarch64\t0\t\tglibc\n\
             glibc-langpack-en.aarch64\t0\t\tglibc-langpack-en\n\
             langpacks-en.noarch\t0\t\tlangpacks-en\n\
             tuned-profiles-foo.noarch\t0\t\ttuned-profiles-foo\n",
            "",
        );
        let added = ids(&[
            "glibc-langpack-en.aarch64",
            "langpacks-en.noarch",
            "tuned-profiles-foo.noarch",
        ]);
        let graph = classify_deps_rpm(&exec, &added, Some(&[])).expect("graph should be available");
        let deps = &graph.depends_on;
        assert_eq!(
            deps["langpacks-en.noarch"],
            ids(&["glibc-langpack-en.aarch64"])
        );
        assert!(deps["glibc-langpack-en.aarch64"].is_empty());
        assert!(
            deps.values()
                .all(|d| !d.contains("tuned-profiles-foo.noarch"))
        );
        assert_eq!(
            graph.held["langpacks-en.noarch"],
            deps["langpacks-en.noarch"]
        );
        // A Supplements is weak, so it never makes a package certain.
        assert!(graph.requires.values().all(HashSet::is_empty));
    }

    #[test]
    fn the_graph_fallback_infers_roots_from_what_held_on_the_host() {
        // No leaf data. app requires `(alternate if (missing-cap if
        // switch))`, and nothing provides missing-cap, so with switch
        // installed the condition fails and app needs no alternate on
        // this host; alternate requires app. In the image, with switch
        // left out, app may need alternate, which is what `depends_on`
        // records, but that edge never held here: alternate and switch
        // are the roots, and app their dependency.
        let exec = dep_graph_executor(
            "alternate app switch",
            "\
@@alternate
R\tapp
@@app
R\t(alternate if (missing-cap if switch))
@@switch
",
            "alternate.noarch\t0\t\talternate\n\
             app.noarch\t0\t\tapp\n\
             switch.noarch\t0\t\tswitch\n",
            "",
        );
        let added: Vec<PackageEntry> = ["alternate", "app", "switch"]
            .iter()
            .map(|n| make_test_entry(n, "noarch"))
            .collect();
        let result = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );
        assert_eq!(
            result.leaf_packages,
            Some(vec!["alternate.noarch".into(), "switch.noarch".into()])
        );
        assert_eq!(
            result.dep_closures.as_ref().expect("closures")["alternate.noarch"],
            vec!["app.noarch"]
        );
        assert_eq!(
            result.dep_alternatives.as_ref().expect("alternatives")["app.noarch"],
            vec!["alternate.noarch"]
        );
    }

    #[test]
    fn the_graph_fallback_leaves_a_cycle_nothing_installs_auto() {
        // No leaf data. alpha and beta require each other and nothing
        // requires either: as released, both are auto, as gamma, which
        // beta requires, is. delta, which nothing reaches, is the root.
        let exec = dep_graph_executor(
            "alpha beta delta gamma",
            "@@alpha\nR\tbeta\n@@beta\nR\talpha\nR\tgamma\n@@delta\n@@gamma\n",
            "alpha.noarch\t0\t\talpha\n\
             beta.noarch\t0\t\tbeta\n\
             delta.noarch\t0\t\tdelta\n\
             gamma.noarch\t0\t\tgamma\n",
            "",
        );
        let added: Vec<PackageEntry> = ["alpha", "beta", "delta", "gamma"]
            .iter()
            .map(|n| make_test_entry(n, "noarch"))
            .collect();
        let result = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );
        assert_eq!(result.leaf_packages, Some(vec!["delta.noarch".into()]));
        assert_eq!(
            result.auto_packages,
            Some(vec![
                "alpha.noarch".into(),
                "beta.noarch".into(),
                "gamma.noarch".into()
            ])
        );
    }

    #[test]
    fn classify_leaf_auto_needs_every_operand_of_a_supplements_and() {
        // plugin Supplements (shared-lib and desktop), with all of them
        // added. app needs only shared-lib, so installing app does not
        // install plugin. desk-app needs both, so it does.
        let exec = dep_graph_executor(
            "app desk-app desktop plugin shared-lib",
            "\
@@app
R\tshared-lib
@@desk-app
R\tshared-lib
R\tdesktop
@@desktop
@@plugin
S\t(shared-lib and desktop)
@@shared-lib
",
            "app.noarch\t0\t\tapp\n\
             desk-app.noarch\t0\t\tdesk-app\n\
             desktop.noarch\t0\t\tdesktop\n\
             plugin.noarch\t0\t\tplugin\n\
             shared-lib.noarch\t0\t\tshared-lib\n",
            "app.noarch\ndesk-app.noarch\n",
        );
        let added: Vec<PackageEntry> = ["app", "desk-app", "desktop", "plugin", "shared-lib"]
            .iter()
            .map(|n| make_test_entry(n, "noarch"))
            .collect();
        let result = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );
        assert_eq!(closure(&result, "app.noarch"), vec!["shared-lib.noarch"]);
        assert_eq!(
            closure(&result, "desk-app.noarch"),
            vec!["desktop.noarch", "plugin.noarch", "shared-lib.noarch"]
        );
    }

    #[test]
    fn classify_leaf_auto_does_not_spread_a_langpack_through_glibc() {
        // With no baseline, glibc is an added package. glibc-langpack-en's
        // Supplements needs glibc and a langpack together, so tree, which
        // needs only glibc, does not install it; langpacks-en does.
        let exec = dep_graph_executor(
            "glibc-langpack-en glibc langpacks-en tree",
            "\
@@glibc
@@glibc-langpack-en
S\t(glibc and (langpacks-en or langpacks-core-en))
@@langpacks-en
R\tlibc.so.6()(64bit)
@@tree
R\tlibc.so.6()(64bit)
",
            "glibc.aarch64\t0\t\tlibc.so.6()(64bit)\n\
             glibc.aarch64\t8\t2.34-284.el9\tglibc\n\
             glibc-langpack-en.aarch64\t8\t2.34-284.el9\tglibc-langpack-en\n\
             langpacks-en.noarch\t8\t3.0-16.el9\tlangpacks-en\n\
             tree.aarch64\t8\t1.8.0-10.el9\ttree\n",
            "langpacks-en.noarch\ntree.aarch64\n",
        );
        let added: Vec<PackageEntry> = [
            ("glibc", "aarch64"),
            ("glibc-langpack-en", "aarch64"),
            ("langpacks-en", "noarch"),
            ("tree", "aarch64"),
        ]
        .iter()
        .map(|(n, a)| make_test_entry(n, a))
        .collect();
        let result = classify_leaf_auto(
            &exec,
            LocalDnf::default(),
            &added,
            &HashSet::new(),
            Some(&[]),
        );
        assert_eq!(closure(&result, "tree.aarch64"), vec!["glibc.aarch64"]);
        assert_eq!(
            closure(&result, "langpacks-en.noarch"),
            vec!["glibc-langpack-en.aarch64", "glibc.aarch64"]
        );
    }

    #[test]
    fn leaf_closure_fires_joint_rules_in_chains_and_through_cycles() {
        // leaf reaches a and b. Rule p1 needs a and b. p1 reaches c, which
        // with a fires rule p2, listed first so it can only fire on a later
        // pass. p2 leads back to the leaf, and rule p3 needs p2 and the
        // leaf itself; p3 leads back to p1, already reached. Rule never
        // needs x, which nothing reaches.
        let depends_on: HashMap<String, HashSet<String>> = [
            ("leaf", &["a", "b"][..]),
            ("p1", &["c"]),
            ("p2", &["leaf"]),
            ("p3", &["p1"]),
        ]
        .into_iter()
        .map(|(from, to)| (from.to_string(), ids(to)))
        .collect();
        let rule = |groups: &[&[&str]], package: &str| JointSupplement {
            groups: groups.iter().map(|g| ids(g)).collect(),
            package: package.to_string(),
        };
        let joint = [
            rule(&[&["c"], &["a"]], "p2"),
            rule(&[&["p2"], &["leaf"]], "p3"),
            rule(&[&["x"], &["a"]], "never"),
            rule(&[&["a"], &["b"]], "p1"),
        ];
        assert_eq!(
            leaf_closure("leaf", &depends_on, &joint),
            ids(&["a", "b", "c", "leaf", "p1", "p2", "p3"])
        );
    }

    #[test]
    fn classify_deps_rpm_keeps_a_tab_inside_an_index_capability() {
        // The capability is the index's last field, so a tab inside it is
        // part of the name. `odd` provides `weird<TAB>cap`; `other`
        // provides `weird`, the text before the tab, and must not match.
        let exec = dep_graph_executor(
            "app odd other",
            "@@app\nR\tweird\tcap\n@@odd\n@@other\n",
            "app.noarch\t0\t\tapp\n\
             odd.noarch\t0\t\tweird\tcap\n\
             other.noarch\t0\t\tweird\n",
            "",
        );
        let added = ids(&["app.noarch", "odd.noarch", "other.noarch"]);
        let deps = classify_deps_rpm(&exec, &added, Some(&[]))
            .expect("graph should be available")
            .depends_on;
        assert_eq!(deps["app.noarch"], ids(&["odd.noarch"]));
    }

    #[test]
    fn classify_deps_rpm_evaluates_rich_dependencies_against_the_host() {
        // Forms measured in RHEL 9.8 rpmdb output. The `if` condition is
        // met by a base-image package (selinux-policy-targeted is not in
        // the added set) or not met at all (no kernel installed). An `or`
        // takes the first operand that is installed.
        let exec = dep_graph_executor(
            "cockpit-ws-selinux cockpit-ws grubby nano vim-minimal",
            "\
@@cockpit-ws
W\t(cockpit-ws-selinux if selinux-policy-targeted)
W\t(grubby if kernel)
R\t(emacs or vim-minimal or nano)
@@cockpit-ws-selinux
@@grubby
@@nano
@@vim-minimal
",
            "cockpit-ws.aarch64\t0\t\tcockpit-ws\n\
             cockpit-ws-selinux.aarch64\t0\t\tcockpit-ws-selinux\n\
             grubby.aarch64\t0\t\tgrubby\n\
             nano.aarch64\t0\t\tnano\n\
             selinux-policy-targeted.noarch\t0\t\tselinux-policy-targeted\n\
             vim-minimal.aarch64\t0\t\tvim-minimal\n",
            "",
        );
        let added = ids(&[
            "cockpit-ws.aarch64",
            "cockpit-ws-selinux.aarch64",
            "grubby.aarch64",
            "nano.aarch64",
            "vim-minimal.aarch64",
        ]);
        let graph = classify_deps_rpm(&exec, &added, Some(&[])).expect("graph should be available");
        assert_eq!(
            graph.held["cockpit-ws.aarch64"],
            ids(&["cockpit-ws-selinux.aarch64", "vim-minimal.aarch64"])
        );
        // What the image may install counts every operand and branch.
        assert_eq!(
            graph.depends_on["cockpit-ws.aarch64"],
            ids(&[
                "cockpit-ws-selinux.aarch64",
                "grubby.aarch64",
                "nano.aarch64",
                "vim-minimal.aarch64"
            ])
        );
    }

    #[test]
    fn classify_deps_rpm_checks_versions_in_rich_dependencies() {
        // Only engine 1 is installed, so `engine >= 2` fails and the
        // `else` branch applies. insights-client's selinux-policy floor,
        // measured on RHEL 9.8, here aimed at an added package: a version
        // floor on a package already present is not a reason to install
        // it, so app gains no edge to foo. A plain requirement still
        // matches by name, as before.
        let exec = dep_graph_executor(
            "app engine fallback foo plugin",
            "\
@@app
W\t(plugin if engine >= 2 else fallback)
R\t(foo >= 2.0 if foo)
@@engine
@@fallback
@@foo
@@plugin
R\tengine
",
            "app.noarch\t8\t1.0-1\tapp\n\
             engine.noarch\t8\t1-1.el9\tengine\n\
             fallback.noarch\t8\t1.0-1\tfallback\n\
             foo.noarch\t8\t2.1-3.el9\tfoo\n\
             plugin.noarch\t8\t2.0-1\tplugin\n",
            "",
        );
        let added = ids(&[
            "app.noarch",
            "engine.noarch",
            "fallback.noarch",
            "foo.noarch",
            "plugin.noarch",
        ]);
        let graph = classify_deps_rpm(&exec, &added, Some(&[])).expect("graph should be available");
        assert_eq!(graph.held["app.noarch"], ids(&["fallback.noarch"]));
        assert_eq!(graph.held["plugin.noarch"], ids(&["engine.noarch"]));
        // What the image may install: both branches, and the floor's foo.
        assert_eq!(
            graph.depends_on["app.noarch"],
            ids(&["fallback.noarch", "foo.noarch", "plugin.noarch"])
        );
        assert_eq!(graph.depends_on["plugin.noarch"], ids(&["engine.noarch"]));
    }

    #[test]
    fn classify_deps_rpm_keeps_a_branch_provider_its_else_also_requires() {
        // Nothing provides feature, so `(feature unless plugin)` holds only
        // while plugin is installed. Without plugin the `else` applies and
        // requires plugin, so app needs plugin whichever branch is taken.
        let exec = dep_graph_executor(
            "app plugin",
            "@@app\nR\t(plugin if (feature unless plugin) else plugin)\n@@plugin\n",
            "app.noarch\t8\t1.0-1\tapp\n\
             plugin.noarch\t8\t1.0-1\tplugin\n",
            "",
        );
        let added = ids(&["app.noarch", "plugin.noarch"]);
        let deps = classify_deps_rpm(&exec, &added, Some(&[]))
            .expect("graph should be available")
            .depends_on;
        assert_eq!(deps["app.noarch"], ids(&["plugin.noarch"]));
    }

    #[test]
    fn classify_deps_rpm_pulls_a_self_conditional_branch_when_the_base_holds_the_condition() {
        // desktop and feature-base are base-image packages (not added).
        // Each `if` condition holds through one of them without the
        // branch's own package, so dnf installs the branch. foo is the only
        // provider of foo, so its version floor still pulls nothing.
        let exec = dep_graph_executor(
            "app foo plugin plugin2",
            "\
@@app
R\t(plugin if (plugin or desktop))
R\t(plugin2 if feature)
R\t(foo >= 2 if foo)
@@foo
@@plugin
@@plugin2
",
            "app.noarch\t8\t1.0-1\tapp\n\
             desktop.noarch\t8\t1.0-1\tdesktop\n\
             feature-base.noarch\t0\t\tfeature\n\
             foo.noarch\t8\t2.1-3.el9\tfoo\n\
             plugin.noarch\t8\t1.0-1\tplugin\n\
             plugin2.noarch\t8\t1.0-1\tplugin2\n\
             plugin2.noarch\t0\t\tfeature\n",
            "",
        );
        let added = ids(&[
            "app.noarch",
            "foo.noarch",
            "plugin.noarch",
            "plugin2.noarch",
        ]);
        let graph = classify_deps_rpm(&exec, &added, Some(&[])).expect("graph should be available");
        assert_eq!(
            graph.held["app.noarch"],
            ids(&["plugin.noarch", "plugin2.noarch"])
        );
        assert_eq!(
            graph.depends_on["app.noarch"],
            ids(&["foo.noarch", "plugin.noarch", "plugin2.noarch"])
        );
    }

    #[test]
    fn parse_sentinel_deps_reads_tags_and_skips_rpmlib() {
        let parsed = parse_sentinel_deps(
            "\
@@dnf
R\t/bin/sh
R\t/bin/sh
R\trpmlib(RichDependencies)
W\t(python3-dbus if NetworkManager)
X\tunknown-tag
untagged line
@@gpg-pubkey
",
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "dnf");
        let relations: Vec<Relation> = parsed[0].deps.iter().map(|(r, _)| *r).collect();
        assert_eq!(relations, vec![Relation::Requires, Relation::Recommends]);
        assert!(!parsed[0].unread);
        assert_eq!(
            parsed[1],
            PackageDeps {
                name: "gpg-pubkey".to_string(),
                deps: Vec::new(),
                unread: false,
            }
        );
    }

    /// A rich dependency nested past the parser's bound, which rpm itself
    /// accepts, marks its package unread when it is a Requires or a
    /// Recommends; an unreadable Supplements is dropped alone.
    #[test]
    fn parse_sentinel_deps_marks_a_requirement_it_cannot_read() {
        let nested = format!("{}helper{}", "(bash and ".repeat(17), ")".repeat(17));
        let parsed = parse_sentinel_deps(&format!(
            "@@app\nR\tbash\nR\t{nested}\n@@tool\nW\t{nested}\n@@addon\nS\t{nested}\n"
        ));
        let unread: Vec<(&str, bool)> = parsed
            .iter()
            .map(|pkg| (pkg.name.as_str(), pkg.unread))
            .collect();
        assert_eq!(unread, [("app", true), ("tool", true), ("addon", false)]);
        assert_eq!(parsed[0].deps.len(), 1, "the readable line is kept");
    }

    /// `app` requires `helper` through 17 nested groups. The collector
    /// cannot read it, so installing `app` may install every other added
    /// package, `helper` and the unrelated `other` alike, and nothing about
    /// it is certain or held on the host: `helper` and `other` stay roots.
    #[test]
    fn classify_deps_rpm_takes_an_unread_requirement_to_need_anything() {
        let nested = format!("{}helper{}", "(bash and ".repeat(17), ")".repeat(17));
        let exec = dep_graph_executor(
            "app helper other",
            &format!("@@app\nR\t{nested}\n@@helper\n@@other\n"),
            "bash.x86_64\t0\t\tbash\n\
             app.noarch\t0\t\tapp\n\
             helper.noarch\t0\t\thelper\n\
             other.noarch\t0\t\tother\n",
            "",
        );
        let added = ids(&["app.noarch", "helper.noarch", "other.noarch"]);
        let graph = classify_deps_rpm(&exec, &added, None).expect("graph");
        assert_eq!(
            graph.depends_on["app.noarch"],
            ids(&["helper.noarch", "other.noarch"])
        );
        assert!(graph.held["app.noarch"].is_empty());
        assert!(graph.requires["app.noarch"].is_empty());
    }

    #[test]
    fn classify_deps_rpm_returns_none_when_provides_index_fails() {
        // A failed index must not read as "no dependencies": returning None
        // sends classification to the dnf fallback instead.
        let exec = MockExecutor::new()
            .with_command(
                &format!("rpm -q --queryformat {} tree", RPM_DEPS_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "@@tree\nR\tlibc.so.6()(64bit)\n".into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: "error: rpmdb open failed".into(),
                },
            );

        let added_ids: HashSet<String> = ["tree.aarch64"].iter().map(|s| s.to_string()).collect();
        assert!(classify_deps_rpm(&exec, &added_ids, Some(&[])).is_none());
    }

    #[test]
    fn classify_deps_rpm_needs_file_ownership_only_for_file_requirements() {
        // A file requirement with ownership unknown sends classification to
        // the dnf fallback. Without one, ownership is not needed.
        let index = "git.aarch64\t0\t\tgit\n\
                     perl-interpreter.aarch64\t0\t\tperl-interpreter\n";
        let added = ids(&["git.aarch64", "perl-interpreter.aarch64"]);
        let with_path = dep_graph_executor(
            "git perl-interpreter",
            "@@git\nR\t/usr/bin/perl\n",
            index,
            "",
        );
        assert!(classify_deps_rpm(&with_path, &added, None).is_none());
        let owners = [ownership("perl-interpreter", &["/usr/bin/perl"])];
        let deps = classify_deps_rpm(&with_path, &added, Some(&owners))
            .expect("graph should be available")
            .depends_on;
        assert_eq!(deps["git.aarch64"], ids(&["perl-interpreter.aarch64"]));

        let no_path = dep_graph_executor(
            "git perl-interpreter",
            "@@git\nR\tperl-interpreter\n",
            index,
            "",
        );
        let deps = classify_deps_rpm(&no_path, &added, None)
            .expect("graph should be available")
            .depends_on;
        assert_eq!(deps["git.aarch64"], ids(&["perl-interpreter.aarch64"]));
    }

    #[test]
    fn classify_deps_rpm_returns_none_when_rpm_unavailable() {
        let exec = MockExecutor::new().with_command(
            &format!("rpm -q --queryformat {} glibc", RPM_DEPS_FORMAT),
            ExecResult {
                exit_code: 1,
                stdout: String::new(),
                stderr: "rpm: command not found".into(),
            },
        );

        let added_ids: HashSet<String> = ["glibc.x86_64"].iter().map(|s| s.to_string()).collect();
        let deps = classify_deps_rpm(&exec, &added_ids, Some(&[]));
        assert!(deps.is_none());
    }

    #[test]
    fn classify_deps_rpm_empty_set_returns_empty_graph() {
        let exec = MockExecutor::new();
        let added_ids: HashSet<String> = HashSet::new();
        let graph =
            classify_deps_rpm(&exec, &added_ids, Some(&[])).expect("empty set should return Some");
        assert!(graph.depends_on.is_empty());
        assert!(graph.joint.is_empty());
    }

    #[test]
    fn filter_capabilities_skips_rpmlib_and_paths() {
        let stdout = "rpmlib(CompressedFileNames) <= 3.0.4-1\n\
                      /usr/bin/sh\n\
                      libc.so.6()(64bit)\n\
                      /sbin/ldconfig\n\
                      libm.so.6()(64bit)\n\
                      rpmlib(PayloadIsZstd) <= 5.4.18-1\n";
        let caps = filter_capabilities(stdout);
        assert_eq!(caps, vec!["libc.so.6()(64bit)", "libm.so.6()(64bit)"]);
    }

    #[test]
    fn filter_capabilities_deduplicates() {
        let stdout = "libc.so.6()(64bit)\n\
                      libc.so.6()(64bit)\n\
                      libm.so.6()(64bit)\n";
        let caps = filter_capabilities(stdout);
        assert_eq!(caps, vec!["libc.so.6()(64bit)", "libm.so.6()(64bit)"]);
    }

    #[test]
    fn filter_capabilities_strips_version_constraints() {
        let stdout = "libc.so.6(GLIBC_2.17)(64bit) >= 2.17\n\
                      libpthread.so.0()(64bit)\n";
        let caps = filter_capabilities(stdout);
        assert_eq!(
            caps,
            vec!["libc.so.6(GLIBC_2.17)(64bit)", "libpthread.so.0()(64bit)"]
        );
    }

    #[test]
    fn name_from_id_extracts_name() {
        assert_eq!(name_from_id("glibc.x86_64"), "glibc");
        assert_eq!(name_from_id("vim-enhanced.noarch"), "vim-enhanced");
        assert_eq!(name_from_id("noarch"), "noarch"); // no dot → return whole string
    }

    #[test]
    fn classify_leaf_auto_uses_rpm_with_bfs_transitive_closure() {
        // Three packages: httpd depends on apr, apr depends on glibc.
        // rpm -qR gives direct deps only → BFS must compute transitive closure.
        let exec = MockExecutor::new()
            .with_command(
                "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n",
                ExecResult {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: "dnf not found".into(),
                },
            )
            // Batched rpm query for all packages (sorted: apr, glibc, httpd)
            .with_command(
                &format!("rpm -q --queryformat {} apr glibc httpd", RPM_DEPS_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "\
@@apr
R\tlibc.so.6()(64bit)
@@glibc
R\trpmlib(CompressedFileNames) <= 3.0.4-1
@@httpd
R\tlibapr-1.so.0()(64bit)
R\tlibc.so.6()(64bit)
"
                    .into(),
                    stderr: String::new(),
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_PROVIDES_INDEX_FORMAT),
                ExecResult {
                    exit_code: 0,
                    stdout: "apr.x86_64\t0\t\tlibapr-1.so.0()(64bit)\n\
                             glibc.x86_64\t0\t\tlibc.so.6()(64bit)\n"
                        .into(),
                    stderr: String::new(),
                },
            );

        let packages = vec![
            PackageEntry {
                name: "httpd".into(),
                version: "2.4.57-5.el9".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                ..Default::default()
            },
            PackageEntry {
                name: "apr".into(),
                version: "1.7.0-12.el9".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                ..Default::default()
            },
            PackageEntry {
                name: "glibc".into(),
                version: "2.34-60.el9".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                ..Default::default()
            },
        ];

        let baseline = HashSet::new();
        let result =
            classify_leaf_auto(&exec, LocalDnf::default(), &packages, &baseline, Some(&[]));
        // httpd is leaf (nothing depends on it).
        assert_eq!(result.leaf_packages, Some(vec!["httpd.x86_64".to_string()]));
        // apr and glibc are auto.
        let mut auto = result.auto_packages.unwrap();
        auto.sort();
        assert_eq!(auto, vec!["apr.x86_64", "glibc.x86_64"]);
        // httpd's dep tree should include BOTH apr and glibc (transitive via BFS).
        let tree = result.leaf_dep_tree.as_object().unwrap();
        let httpd_deps: Vec<String> =
            serde_json::from_value(tree.get("httpd.x86_64").unwrap().clone()).unwrap();
        assert!(httpd_deps.contains(&"apr.x86_64".to_string()));
        assert!(httpd_deps.contains(&"glibc.x86_64".to_string()));
    }

    #[test]
    fn test_parse_group_info_packages() {
        let stdout = "\
Group: Container Management
 Description: Tools for managing Linux containers
 Mandatory Packages:
   podman
   buildah
   skopeo
 Default Packages:
   containernetworking-plugins
   crun
 Optional Packages:
   toolbox
   udica
";
        let parsed = parse_group_info_packages(stdout);
        assert!(parsed.complete);
        assert_eq!(
            parsed.packages,
            GroupPackages {
                required: vec![
                    "buildah".into(),
                    "containernetworking-plugins".into(),
                    "crun".into(),
                    "podman".into(),
                    "skopeo".into(),
                ],
                optional: vec!["toolbox".into(), "udica".into()],
            }
        );
    }

    /// A line inside a package list that is not one package name, or a
    /// package list the parser does not know, leaves the block incomplete.
    #[test]
    fn group_info_with_an_unread_line_is_incomplete() {
        for block in [
            " Mandatory Packages:\n   podman\n   =buildah\n",
            " Default Packages:\n   podman extra\n",
            " Mandatory Packages:\n   podman\n Recommended Packages:\n   crun\n",
        ] {
            assert!(!parse_group_info_packages(block).complete, "{block}");
        }
        let wrapped = " Description: Tools for managing\n   Linux containers\n \
                       Mandatory Packages:\n   podman\n";
        assert!(
            !parse_group_info_packages(wrapped).complete,
            "a line outside every field and list is not one dnf 4 prints"
        );
    }

    /// A blank line ends a package list: a package name after it is not
    /// read as part of any list, so the block is not complete, and neither
    /// is one with an unknown line after a blank.
    #[test]
    fn group_info_with_a_line_after_a_blank_is_incomplete() {
        for block in [
            " Mandatory Packages:\n   a\n\n   b\n",
            " Mandatory Packages:\n   a\n\n Something else\n",
            " Mandatory Packages:\n   a\n\n Foo: bar\n",
        ] {
            assert!(!parse_group_info_packages(block).complete, "{block:?}");
        }
    }

    /// Every line dnf 4 prints for a group, verbose fields included,
    /// with the blank line that follows the block, is read.
    #[test]
    fn group_info_as_dnf4_prints_it_is_complete() {
        let block = " Group-Id: container-management\n \
                     Description: Tools for managing Linux containers\n \
                     Language: en\n \
                     Mandatory Packages:\n   buildah\n   podman\n \
                     Default Packages:\n   containernetworking-plugins\n \
                     Optional Packages:\n   python3-psutil\n \
                     Conditional Packages:\n   toolbox\n\n";
        let parsed = parse_group_info_packages(block);
        assert!(parsed.complete);
        assert_eq!(
            parsed.packages,
            GroupPackages {
                required: vec![
                    "buildah".into(),
                    "containernetworking-plugins".into(),
                    "podman".into()
                ],
                optional: vec!["python3-psutil".into()],
            }
        );
    }

    /// A group the info output describes twice, and one it does not
    /// describe, are unverified; info failing leaves every group so.
    #[test]
    fn groups_the_info_does_not_describe_once_are_unverified() {
        let parsed = parse_batched_group_info(
            "Group: A\n Mandatory Packages:\n   a\nGroup: A\n Mandatory Packages:\n   b\n",
        );
        assert!(!parsed["A"].complete);

        let list = ExecResult {
            stdout: "Installed Groups:\n   A\n   B\n".into(),
            exit_code: 0,
            ..Default::default()
        };
        let described = MockExecutor::new()
            .with_command("env LC_ALL=C dnf -C group list --installed", list.clone())
            .with_command(
                "env LC_ALL=C dnf -C group info A B",
                ExecResult {
                    stdout: "Group: A\n Mandatory Packages:\n   a\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            );
        let groups = collect_installed_groups(&described, Refresh::Finished)
            .0
            .expect("groups");
        assert_eq!(
            groups
                .iter()
                .map(|g| (g.name.as_str(), g.membership.clone()))
                .collect::<Vec<_>>(),
            vec![
                ("A", GroupMembership::Verified { missing: vec![] }),
                ("B", GroupMembership::Unverified),
            ]
        );

        let failed = MockExecutor::new()
            .with_command("env LC_ALL=C dnf -C group list --installed", list)
            .with_command(
                "env LC_ALL=C dnf -C group info A B",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );
        let groups = collect_installed_groups(&failed, Refresh::Finished)
            .0
            .expect("groups");
        assert!(
            groups
                .iter()
                .all(|g| g.membership == GroupMembership::Unverified)
        );
    }

    #[test]
    fn test_parse_group_info_empty() {
        let parsed = parse_group_info_packages("");
        assert!(parsed.complete);
        assert_eq!(parsed.packages, GroupPackages::default());
    }

    #[test]
    fn test_installed_groups_filter_to_installed_only() {
        // Mock rpm -qa output with only some packages installed
        let rpm_qa_output = "\
0:bash-5.2.26-3.el9.x86_64
0:vim-enhanced-9.0.1592-1.el9.x86_64
0:httpd-2.4.57-5.el9.x86_64
";
        // Mock file ownership (required by inspector)
        let file_ownership_output = "\
@@bash
/usr/bin/bash
@@vim-enhanced
/usr/bin/vim
@@httpd
/usr/sbin/httpd
";
        // Mock dnf group list output
        let group_list_output = "\
Installed Groups:
   Development Tools
";
        // Mock dnf group info output listing MORE packages than are installed
        let group_info_output = "\
Group: Development Tools
 Description: A basic development environment
 Mandatory Packages:
   gcc
   make
 Default Packages:
   bash
   vim-enhanced
 Optional Packages:
   httpd
   gdb
   strace
";
        let exec = with_no_ghost_paths(MockExecutor::new())
            .with_command(
                &format!("rpm -qa --queryformat {}\n", RPM_QA_FORMAT),
                ExecResult {
                    stdout: rpm_qa_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                &format!("rpm -qa --queryformat {}", RPM_FILE_OWNERSHIP_FORMAT),
                ExecResult {
                    stdout: file_ownership_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "env LC_ALL=C dnf -C group list --installed",
                ExecResult {
                    stdout: group_list_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "env LC_ALL=C dnf -C group info Development Tools",
                ExecResult {
                    stdout: group_info_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "dnf makecache",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        if let SectionData::Rpm(rpm) = &output.section {
            let groups = rpm.installed_groups.as_ref().unwrap();
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].name, "Development Tools");

            // The definition's mandatory and default packages are gcc, make,
            // bash and vim-enhanced, and only bash and vim-enhanced are
            // installed; of the optional httpd, gdb and strace, only httpd.
            assert_eq!(groups[0].members, vec!["bash", "vim-enhanced"]);
            assert_eq!(
                groups[0].membership,
                GroupMembership::Verified {
                    missing: vec!["gcc".into(), "make".into()]
                }
            );
            assert_eq!(groups[0].optional_installed, vec!["httpd"]);
        } else {
            panic!("expected SectionData::Rpm");
        }
    }

    // --- gpgkey= references: dnf variables, warnings, repo-file syntax ---

    const PGP_KEY: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----\nkey\n";

    /// `rpm -q --whatprovides` for the first release capability dnf probes,
    /// answered the way RHEL 10.2's `redhat-release` answers it.
    fn with_el10_release(mock: MockExecutor) -> MockExecutor {
        mock.with_command(
            "rpm -q --whatprovides system-release(releasever) --queryformat \
             @@%{NAME}\t%{VERSION}\n[%{PROVIDENAME}\t%{PROVIDEFLAGS}\t%{PROVIDEVERSION}\n]",
            ExecResult {
                stdout: "@@redhat-release\t10.2\n\
                         redhat-release\t8\t10.2-0.13.el10\n\
                         system-release(releasever)\t8\t10.2\n\
                         system-release(releasever_major)\t8\t10\n"
                    .into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_command(
            "uname -m",
            ExecResult {
                stdout: "aarch64\n".into(),
                exit_code: 0,
                ..Default::default()
            },
        )
    }

    /// EPEL 10's `epel.repo`, three sections naming one key.
    const EL10_EPEL_REPO: &str = "\
[epel]
name=Extra Packages for Enterprise Linux $releasever_major${releasever_minor:+.$releasever_minor} - $basearch
metalink=https://mirrors.fedoraproject.org/metalink?repo=epel-$releasever_major${releasever_minor:+.$releasever_minor}&arch=$basearch
enabled=1
gpgcheck=1
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major

[epel-debuginfo]
enabled=0
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major

[epel-source]
enabled=0
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major
";

    struct GpgCase {
        name: &'static str,
        repo: &'static str,
        host: fn(MockExecutor) -> MockExecutor,
        keys: &'static [&'static str],
        /// Text every unread-key warning must contain; `None` asserts that
        /// no GPG key warning is emitted.
        warning: Option<&'static str>,
    }

    fn inspect_with_epel_repo(case: &GpgCase) -> (Vec<String>, Vec<String>) {
        let exec = (case.host)(with_el10_release(
            build_rpm_mock_executor().with_file("/etc/yum.repos.d/epel.repo", case.repo),
        ));
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = &output.section else {
            panic!("expected SectionData::Rpm");
        };
        let mut keys: Vec<String> = rpm.gpg_keys.iter().map(|k| k.path.clone()).collect();
        keys.sort();
        keys.dedup();
        let warnings = output
            .warnings
            .iter()
            .filter(|w| w.message.contains("GPG key"))
            .map(|w| w.message.clone())
            .collect();
        (keys, warnings)
    }

    #[test]
    fn gpgkey_references_are_expanded_with_the_hosts_dnf_variables() {
        let cases = [
            GpgCase {
                name: "EL10 epel.repo, $releasever_major",
                repo: EL10_EPEL_REPO,
                host: |m| m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10", PGP_KEY),
                keys: &["/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10"],
                warning: None,
            },
            GpgCase {
                name: "$releasever",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-r-$releasever\n",
                host: |m| m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-r-10.2", PGP_KEY),
                keys: &["/etc/pki/rpm-gpg/RPM-GPG-KEY-r-10.2"],
                warning: None,
            },
            GpgCase {
                name: "$basearch",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-r-$basearch\n",
                host: |m| m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-r-aarch64", PGP_KEY),
                keys: &["/etc/pki/rpm-gpg/RPM-GPG-KEY-r-aarch64"],
                warning: None,
            },
            GpgCase {
                name: "custom variable from /etc/dnf/vars",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-$keyname\n",
                host: |m| {
                    m.with_dir("/etc/dnf/vars", vec!["keyname"])
                        .with_file("/etc/dnf/vars/keyname", "corp\n")
                        .with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-corp", PGP_KEY)
                },
                keys: &["/etc/pki/rpm-gpg/RPM-GPG-KEY-corp"],
                warning: None,
            },
            GpgCase {
                name: "${var} brace form",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-${releasever_major}\n",
                host: |m| m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10", PGP_KEY),
                keys: &["/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10"],
                warning: None,
            },
            GpgCase {
                name: "unknown variable",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-$nosuchvar\n",
                host: |m| m,
                keys: &[],
                warning: Some("$nosuchvar is not defined"),
            },
            GpgCase {
                name: "variable whose value holds a path",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/$keyname\n",
                host: |m| {
                    m.with_dir("/etc/dnf/vars", vec!["keyname"])
                        .with_file("/etc/dnf/vars/keyname", "../../shadow\n")
                        .with_file("/etc/shadow", PGP_KEY)
                },
                keys: &[],
                warning: Some("not a plain path segment"),
            },
            GpgCase {
                name: "literal path that does not exist",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-missing\n",
                host: |m| m,
                keys: &[],
                warning: Some("/etc/pki/rpm-gpg/RPM-GPG-KEY-missing could not be read"),
            },
            GpgCase {
                name: "spaces around =",
                repo: "[r]\ngpgkey = file:///etc/pki/rpm-gpg/RPM-GPG-KEY-spaced\n",
                host: |m| m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-spaced", PGP_KEY),
                keys: &["/etc/pki/rpm-gpg/RPM-GPG-KEY-spaced"],
                warning: None,
            },
            GpgCase {
                name: "value continued on indented lines",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-one\n  \
                       file:///etc/pki/rpm-gpg/RPM-GPG-KEY-two\n\
                       \tfile:///etc/pki/rpm-gpg/RPM-GPG-KEY-three\nenabled=1\n",
                host: |m| {
                    m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-one", PGP_KEY)
                        .with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-two", PGP_KEY)
                        .with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-three", PGP_KEY)
                },
                keys: &[
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-one",
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-three",
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-two",
                ],
                warning: None,
            },
            GpgCase {
                name: "three sections naming one unreadable key give one warning",
                repo: "\
[epel]
enabled=1
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$nosuchvar

[epel-debuginfo]
enabled=0
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$nosuchvar

[epel-source]
enabled=0
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$nosuchvar
",
                host: |m| m,
                keys: &[],
                warning: Some("$nosuchvar is not defined"),
            },
            GpgCase {
                name: "an indented gpgkey= line continues the previous value",
                repo: "[r]\nenabled=1\n  gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-indented\n",
                host: |m| m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-indented", PGP_KEY),
                keys: &[],
                warning: None,
            },
            GpgCase {
                name: "a key file that is not a PGP block",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-garbage\n",
                host: |m| m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-garbage", "not a key\n"),
                // Recorded excluded with its content replaced, so nothing
                // ships it, and now said in the snapshot.
                keys: &["/etc/pki/rpm-gpg/RPM-GPG-KEY-garbage"],
                warning: Some(
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-garbage does not contain a PGP public key block",
                ),
            },
            GpgCase {
                name: "a key file that also holds private key material",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-private\n",
                host: |m| {
                    m.with_file(
                        "/etc/pki/rpm-gpg/RPM-GPG-KEY-private",
                        "Signing material for the build host.\n\
                         -----BEGIN PGP PRIVATE KEY BLOCK-----\nlQdGB\n\
                         -----END PGP PRIVATE KEY BLOCK-----\n\
                         -----BEGIN PGP PUBLIC KEY BLOCK-----\nmQINB\n",
                    )
                },
                // Refused like a non-key file, with the reason that is true
                // of it and a remedy that names a public-only key file. The
                // line of prose keeps it from being a whole-file key, which
                // the read gate withholds before this reader sees it.
                keys: &["/etc/pki/rpm-gpg/RPM-GPG-KEY-private"],
                warning: Some(
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-private holds PGP private key material. \
                     If the image enables a repo from that file, dnf cannot verify its \
                     packages. To fix it, put a file holding only the repo's public key",
                ),
            },
            GpgCase {
                name: "https key is fetched by dnf, not collected or warned about",
                repo: "[r]\ngpgkey=https://example.com/$nosuchvar.asc\n",
                host: |m| m,
                keys: &[],
                warning: None,
            },
        ];

        for case in &cases {
            let (keys, warnings) = inspect_with_epel_repo(case);
            assert_eq!(keys, case.keys, "{}: collected keys", case.name);
            match case.warning {
                None => assert!(warnings.is_empty(), "{}: {warnings:?}", case.name),
                Some(text) => {
                    assert_eq!(warnings.len(), 1, "{}: {warnings:?}", case.name);
                    assert!(
                        warnings[0].contains(text) && warnings[0].contains("epel.repo"),
                        "{}: {warnings:?}",
                        case.name
                    );
                }
            }
        }
    }

    /// The whole warning, for an expansion failure and for a path that
    /// could not be read: what was not collected, from which repo file,
    /// when it matters, and what to do.
    #[test]
    fn gpg_key_warnings_say_when_they_matter_and_what_to_do() {
        let cases = [
            GpgCase {
                name: "unknown variable",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-$nosuchvar\n",
                host: |m| m,
                keys: &[],
                warning: Some(
                    "GPG key /etc/pki/rpm-gpg/RPM-GPG-KEY-$nosuchvar named in \
                     /etc/yum.repos.d/epel.repo was not collected: dnf variable $nosuchvar \
                     is not defined on this host. If the image enables a repo from that \
                     file, dnf cannot verify its packages. To fix it, change that gpgkey= \
                     line to name a key file the image has before the package install.",
                ),
            },
            GpgCase {
                name: "missing file",
                repo: "[r]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-missing\n",
                host: |m| m,
                keys: &[],
                warning: Some(
                    "GPG key /etc/pki/rpm-gpg/RPM-GPG-KEY-missing named in \
                     /etc/yum.repos.d/epel.repo was not collected: \
                     /etc/pki/rpm-gpg/RPM-GPG-KEY-missing could not be read. If the image \
                     enables a repo from that file, dnf cannot verify its packages. To fix \
                     it, put the repo's public key in the build context and COPY it to \
                     /etc/pki/rpm-gpg/RPM-GPG-KEY-missing before the package install, or \
                     change that gpgkey= line.",
                ),
            },
        ];
        for case in &cases {
            let (_, warnings) = inspect_with_epel_repo(case);
            assert_eq!(warnings, case.warning.as_slice(), "{}", case.name);
        }
    }

    /// Inspect the stock mock host with extra setup and an optional
    /// baseline, returning the rpm section and its GPG key warnings.
    fn inspect_gpg_host(
        host: impl FnOnce(MockExecutor) -> MockExecutor,
        baseline: Option<&BaselineData>,
    ) -> (RpmSection, Vec<String>) {
        let exec = host(with_el10_release(build_rpm_mock_executor()));
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: baseline,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = output.section else {
            panic!("expected SectionData::Rpm");
        };
        let warnings = output
            .warnings
            .iter()
            .filter(|w| w.message.contains("GPG key"))
            .map(|w| w.message.clone())
            .collect();
        (rpm, warnings)
    }

    /// A key named by many sections, across repo files and in different
    /// spellings, is recorded once, with every spelling that named it.
    /// RHEL's `redhat.repo` names the stock key from hundreds of sections.
    #[test]
    fn a_key_named_by_several_sections_is_recorded_once() {
        let (rpm, warnings) = inspect_gpg_host(
            |m| {
                m.with_file("/etc/yum.repos.d/epel.repo", EL10_EPEL_REPO)
                    .with_file(
                        "/etc/yum.repos.d/redhat.repo",
                        "[a]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-${releasever_major}\n\
                         [b]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10\n\
                         [c]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10\n",
                    )
                    .with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10", PGP_KEY)
            },
            None,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let recorded: Vec<(&str, Vec<&str>)> = rpm
            .gpg_keys
            .iter()
            .map(|k| {
                (
                    k.path.as_str(),
                    k.gpgkey_references.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            recorded,
            [(
                "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10",
                vec![
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major",
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-${releasever_major}",
                ]
            )]
        );
        assert!(rpm.gpg_keys[0].disposition.is_included());
    }

    const STOCK_KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release";
    const EPEL_KEY: &str = "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10";

    /// A base image's `redhat-release` version, release and architecture.
    type Base = (&'static str, &'static str, &'static str);
    /// The host fixture's own major and architecture.
    const EL10_AARCH64: Base = ("10.2", "21.el10", "aarch64");
    /// A base of another major than the EL10 host fixture.
    const EL9_AARCH64: Base = ("9.8", "1.el9", "aarch64");
    /// A base of another architecture than the aarch64 host fixture.
    const EL10_X86_64: Base = ("10.2", "21.el10", "x86_64");

    /// A base image that ships `redhat-release` and `bash`, not
    /// `epel-release`, at `version`-`release` on `arch`.
    fn base_with_redhat_release((version, release, arch): Base) -> BaselineData {
        let entry = |name: &str| BaselinePackageEntry {
            name: name.into(),
            epoch: Some("0".into()),
            version: version.into(),
            release: release.into(),
            arch: arch.into(),
        };
        BaselineData {
            image_digest: "sha256:base".into(),
            packages: ["redhat-release", "bash"]
                .into_iter()
                .map(|n| (format!("{n}.{arch}"), entry(n)))
                .collect(),
            extracted_at: "2026-11-11T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        }
    }

    /// A RHEL 10.2 host with `redhat.repo` naming the stock key from two
    /// sections and `epel.repo` naming EPEL's. `owners` is the
    /// file-ownership output, `rpm_va` the `rpm -Va` output and `va_exit`
    /// its exit code: 1 with output is rpm reporting modified files, 1
    /// with none is `rpm -Va` failing.
    fn host_with_stock_and_epel_keys(
        m: MockExecutor,
        owners: &str,
        rpm_va: &str,
        va_exit: i32,
    ) -> MockExecutor {
        m.with_file(
            "/etc/yum.repos.d/redhat.repo",
            "[rhel-10-baseos]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release\n\
             [rhel-10-appstream]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release\n",
        )
        .with_file("/etc/yum.repos.d/epel.repo", EL10_EPEL_REPO)
        .with_file(
            STOCK_KEY,
            "The following public key ...\n\n-----BEGIN PGP PUBLIC KEY BLOCK-----\nrh\n",
        )
        .with_file(EPEL_KEY, PGP_KEY)
        .with_command(
            &format!("rpm -qa --queryformat {}", RPM_FILE_OWNERSHIP_FORMAT),
            ExecResult {
                stdout: owners.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
        .with_command(
            "rpm -Va",
            ExecResult {
                stdout: rpm_va.into(),
                exit_code: va_exit,
                ..Default::default()
            },
        )
    }

    /// A key whose owning package the base image ships, and which `rpm -V`
    /// reports unmodified, is the base image's own file: it is recorded
    /// once, excluded with that reason, and raises no warning. The owner is
    /// matched by package name, so a base of another major or architecture
    /// than the host still ships it: a RHEL 9 host scanned against a RHEL
    /// 10 base is the case the rule exists for. A key owned only by a
    /// package the base lacks (EPEL's), a modified one, and an unowned one
    /// are carried, and so is every key when there is no baseline or
    /// `rpm -Va` failed.
    #[test]
    fn a_key_the_base_image_ships_unmodified_is_left_out() {
        const OWNED: &str = "@@bash\n/usr/bin/bash\n\
                             @@redhat-release\n/etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release\n\
                             @@epel-release\n/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10\n";
        const UNOWNED: &str = "@@bash\n/usr/bin/bash\n";
        const STOCK_MODIFIED: &str = "S.5....T.    /etc/pki/rpm-gpg/RPM-GPG-KEY-redhat-release\n";
        const OTHER_MODIFIED: &str = "S.5....T.  c /etc/bashrc\n";

        struct Case {
            name: &'static str,
            owners: &'static str,
            rpm_va: &'static str,
            va_exit: i32,
            baseline: Option<Base>,
            /// `shipped_by_base` of the stock key; `None` means carried.
            stock: Option<&'static str>,
        }
        let cases = [
            Case {
                name: "stock key, base package, unmodified",
                owners: OWNED,
                rpm_va: "",
                va_exit: 0,
                baseline: Some(EL10_AARCH64),
                stock: Some("redhat-release"),
            },
            Case {
                name: "RHEL 9.8 base against the RHEL 10 host",
                owners: OWNED,
                rpm_va: "",
                va_exit: 0,
                baseline: Some(EL9_AARCH64),
                stock: Some("redhat-release"),
            },
            Case {
                name: "x86_64 base against the aarch64 host",
                owners: OWNED,
                rpm_va: "",
                va_exit: 0,
                baseline: Some(EL10_X86_64),
                stock: Some("redhat-release"),
            },
            Case {
                name: "stock key modified on the host",
                owners: OWNED,
                rpm_va: STOCK_MODIFIED,
                va_exit: 1,
                baseline: Some(EL10_AARCH64),
                stock: None,
            },
            Case {
                name: "stock key owned by no package",
                owners: UNOWNED,
                rpm_va: "",
                va_exit: 0,
                baseline: Some(EL10_AARCH64),
                stock: None,
            },
            Case {
                name: "no baseline",
                owners: OWNED,
                rpm_va: "",
                va_exit: 0,
                baseline: None,
                stock: None,
            },
            Case {
                name: "rpm -Va failed",
                owners: OWNED,
                rpm_va: "",
                va_exit: 1,
                baseline: Some(EL10_AARCH64),
                stock: None,
            },
            Case {
                // The real executor reports a signal kill as exit -1, with
                // whatever the child had printed: a partial report.
                name: "rpm -Va killed after partial output",
                owners: OWNED,
                rpm_va: OTHER_MODIFIED,
                va_exit: -1,
                baseline: Some(EL10_AARCH64),
                stock: None,
            },
            Case {
                name: "rpm -Va exited 2 with output",
                owners: OWNED,
                rpm_va: OTHER_MODIFIED,
                va_exit: 2,
                baseline: Some(EL10_AARCH64),
                stock: None,
            },
            Case {
                name: "rpm -Va reported another file",
                owners: OWNED,
                rpm_va: OTHER_MODIFIED,
                va_exit: 1,
                baseline: Some(EL10_AARCH64),
                stock: Some("redhat-release"),
            },
        ];

        for case in &cases {
            let base = case.baseline.map(base_with_redhat_release);
            let (rpm, warnings) = inspect_gpg_host(
                |m| host_with_stock_and_epel_keys(m, case.owners, case.rpm_va, case.va_exit),
                base.as_ref(),
            );
            assert!(warnings.is_empty(), "{}: {warnings:?}", case.name);
            let at = |path: &str| -> Vec<&inspectah_core::types::rpm::RepoFile> {
                rpm.gpg_keys.iter().filter(|k| k.path == path).collect()
            };

            let stock = at(STOCK_KEY);
            assert_eq!(stock.len(), 1, "{}: stock key recorded once", case.name);
            assert_eq!(
                stock[0].shipped_by_base.as_deref(),
                case.stock,
                "{}: stock key",
                case.name
            );
            assert_eq!(
                stock[0].disposition.is_included(),
                case.stock.is_none(),
                "{}: stock key carried",
                case.name
            );
            if case.stock.is_some() {
                assert_eq!(
                    stock[0].base_image_ships_reason().as_deref(),
                    Some("the base image ships it (redhat-release, unmodified on the source host)"),
                    "{}",
                    case.name
                );
            }

            let epel = at(EPEL_KEY);
            assert_eq!(epel.len(), 1, "{}: EPEL key recorded once", case.name);
            assert!(
                epel[0].disposition.is_included() && epel[0].shipped_by_base.is_none(),
                "{}: EPEL's key is owned by epel-release, not in the base, and carried",
                case.name
            );
        }
    }

    /// A package-mode scan whose `rpm -Va` fails records one warning that
    /// says modified RPM-owned configuration files may be missing. rpm's
    /// own non-zero exit (1 with a report of modified files) is not a
    /// failure; 1 with nothing reported, any other exit, a kill or timeout
    /// (-1) and a command that cannot run (127) are.
    #[test]
    fn a_failed_rpm_va_raises_one_warning() {
        const MODIFIED: &str = "S.5....T.  c /etc/bashrc\n";
        struct Case {
            name: &'static str,
            /// `rpm -Va`'s output and exit code.
            va: (&'static str, i32),
            warns: bool,
        }
        let cases = [
            Case {
                name: "clean verify",
                va: ("", 0),
                warns: false,
            },
            Case {
                name: "rpm reports a modified file",
                va: (MODIFIED, 1),
                warns: false,
            },
            Case {
                name: "exit 1 with nothing reported",
                va: ("", 1),
                warns: true,
            },
            Case {
                name: "killed or timed out after partial output",
                va: (MODIFIED, -1),
                warns: true,
            },
            Case {
                name: "exit 2 with output",
                va: (MODIFIED, 2),
                warns: true,
            },
            Case {
                // The real executor answers 127 when it cannot spawn.
                name: "rpm -Va cannot run",
                va: ("", 127),
                warns: true,
            },
        ];
        for case in &cases {
            let (stdout, exit_code) = case.va;
            let exec = with_el10_release(build_rpm_mock_executor()).with_command(
                "rpm -Va",
                ExecResult {
                    stdout: stdout.into(),
                    exit_code,
                    ..Default::default()
                },
            );
            let source = SourceSystem::PackageBased {
                os_release: test_os_release(),
            };
            let ctx = InspectionContext {
                source_system: &source,
                executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
                rpm_state: None,
                baseline_data: None,
                accounts: &inspectah_core::accounts::HostAccounts::empty(),
                ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            };
            let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
            let failed: Vec<&Warning> = output
                .warnings
                .iter()
                .filter(|w| inspectah_core::types::rpm::is_rpm_va_failed_warning(w))
                .collect();
            assert_eq!(failed.len(), usize::from(case.warns), "{}", case.name);
            if let Some(w) = failed.first() {
                assert_eq!(w.inspector, "rpm", "{}", case.name);
                for text in [
                    "modified RPM-owned configuration files may be missing",
                    "check the exported configuration against the host",
                    "fix the cause and re-scan",
                ] {
                    assert!(w.message.contains(text), "{}: {}", case.name, w.message);
                }
            }
        }
    }

    /// The key records the `gpgkey=` path that named it when that differs
    /// from where it was read, so a consumer reading the repo file back can
    /// match its section to the key.
    #[test]
    fn a_key_named_with_a_variable_records_the_literal_path() {
        let case = GpgCase {
            name: "EL10 epel.repo",
            repo: "[epel]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major\n\
                   [lit]\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-lit\n",
            host: |m| {
                m.with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10", PGP_KEY)
                    .with_file("/etc/pki/rpm-gpg/RPM-GPG-KEY-lit", PGP_KEY)
            },
            keys: &[],
            warning: None,
        };
        let exec = (case.host)(with_el10_release(
            build_rpm_mock_executor().with_file("/etc/yum.repos.d/epel.repo", case.repo),
        ));
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        let SectionData::Rpm(rpm) = &output.section else {
            panic!("expected SectionData::Rpm");
        };
        let recorded: Vec<(&str, Vec<&str>)> = rpm
            .gpg_keys
            .iter()
            .map(|k| {
                (
                    k.path.as_str(),
                    k.gpgkey_references.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            recorded,
            [
                (
                    "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-10",
                    vec!["/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-$releasever_major"]
                ),
                ("/etc/pki/rpm-gpg/RPM-GPG-KEY-lit", vec![]),
            ],
            "{}",
            case.name
        );
    }

    // --- dnf repository metadata: makecache, then cache-only queries ---

    /// How long a cold `dnf group list` took on RHEL 9.8 with an empty
    /// metadata cache, and a cold `dnf makecache` there.
    const COLD_GROUP_LIST: std::time::Duration = std::time::Duration::from_secs(56);
    const COLD_MAKECACHE: std::time::Duration = std::time::Duration::from_secs(54);

    const GROUP_LIST_WITH_ENVIRONMENT: &str = "\
Updating Subscription Management repositories.
Last metadata expiration check: 0:00:23 ago on Fri Dec  4 08:57:01 2026.
Installed Environment Groups:
   Minimal Install
Installed Groups:
   Container Management
";

    const CONTAINER_MANAGEMENT_INFO: &str = "\
Group: Container Management
 Description: Tools for managing Linux containers
 Mandatory Packages:
   bash
";

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }

    fn exited(code: i32) -> ExecResult {
        ExecResult {
            stderr: "Error: Cache-only enabled but no cache for 'baseos'\n".into(),
            exit_code: code,
            ..Default::default()
        }
    }

    /// The rpm inspector's section and warnings over `exec`.
    fn inspect_rpm(exec: &MockExecutor) -> (RpmSection, Vec<Warning>) {
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = RpmInspector::new().inspect(&ctx, &NullProgress).unwrap();
        match output.section {
            SectionData::Rpm(rpm) => (rpm, output.warnings),
            _ => panic!("expected SectionData::Rpm"),
        }
    }

    /// The warnings carrying `code`, as their wire form.
    fn coded(warnings: &[Warning], code: &str) -> Vec<serde_json::Value> {
        warnings
            .iter()
            .filter(|w| w.code() == Some(code))
            .map(|w| serde_json::to_value(w).unwrap())
            .collect()
    }

    /// A cold cache: the plain group list takes longer than the default
    /// budget, as on RHEL 9. Once `dnf makecache` has built the cache
    /// under its own budget, the cache-only list answers, and the groups
    /// are kept.
    #[test]
    fn slow_cold_group_list_keeps_groups_once_makecache_primed_the_cache() {
        let exec = build_rpm_mock_executor()
            .with_cold_dnf_cache()
            .with_slow_command(
                "env LC_ALL=C dnf group list --installed",
                COLD_GROUP_LIST,
                ok(GROUP_LIST_WITH_ENVIRONMENT),
            )
            .with_slow_command(
                "dnf makecache",
                COLD_MAKECACHE,
                ok("Metadata cache created.\n"),
            )
            .with_command(
                "env LC_ALL=C dnf -C group list --installed",
                ok(GROUP_LIST_WITH_ENVIRONMENT),
            )
            .with_command(
                "env LC_ALL=C dnf -C group info Container Management",
                ok(CONTAINER_MANAGEMENT_INFO),
            );
        let (rpm, warnings) = inspect_rpm(&exec);
        let groups = rpm.installed_groups.expect("groups were listed");
        assert_eq!(
            groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["Container Management"]
        );
        assert!(
            coded(&warnings, "dnf_query_failed").is_empty(),
            "{warnings:?}"
        );
        assert!(
            coded(&warnings, "dnf_metadata_refresh_failed").is_empty(),
            "{warnings:?}"
        );
    }

    /// The metadata queries run cache-only, after one `dnf makecache` with
    /// the long budget; nothing else gets more than the default.
    #[test]
    fn metadata_queries_run_cache_only_after_makecache() {
        let exec = build_rpm_mock_executor()
            .with_command("dnf makecache", ok("Metadata cache created.\n"))
            .with_command(
                "env LC_ALL=C dnf -C group list --installed",
                ok(GROUP_LIST_WITH_ENVIRONMENT),
            )
            .with_command(
                "env LC_ALL=C dnf -C group info Container Management",
                ok(CONTAINER_MANAGEMENT_INFO),
            );
        inspect_rpm(&exec);
        let budgets = exec.command_budgets();
        let dnf: Vec<(&str, u64)> = budgets
            .iter()
            .filter(|(line, _)| line.contains("makecache") || line.contains(" group "))
            .map(|(line, budget)| (line.as_str(), budget.as_secs()))
            .collect();
        assert_eq!(
            dnf,
            [
                ("dnf makecache", 120),
                ("env LC_ALL=C dnf -C group list --installed", 30),
                ("env LC_ALL=C dnf -C group info Container Management", 30),
            ]
        );
        assert!(
            budgets
                .iter()
                .filter(|(line, _)| line != "dnf makecache")
                .all(|(_, budget)| budget.as_secs() == 30),
            "{budgets:?}"
        );
    }

    /// A group list that fails even cache-only leaves the groups unknown
    /// and says why: never an empty list.
    #[test]
    fn failed_group_list_records_unknown_groups_and_a_coded_warning() {
        for (result, failure) in [
            (
                exited(1),
                serde_json::json!({"kind": "exited", "exit_code": 1}),
            ),
            (
                inspectah_core::traits::executor::timed_out_result(
                    std::time::Duration::from_secs(30),
                    "env",
                    &["LC_ALL=C", "dnf", "-C", "group", "list", "--installed"],
                ),
                serde_json::json!({"kind": "timed_out", "seconds": 30}),
            ),
        ] {
            let exec = build_rpm_mock_executor()
                .with_command("dnf makecache", ok("Metadata cache created.\n"))
                .with_command("env LC_ALL=C dnf -C group list --installed", result);
            let (rpm, warnings) = inspect_rpm(&exec);
            assert_eq!(rpm.installed_groups, None);
            let found = coded(&warnings, "dnf_query_failed");
            assert_eq!(found.len(), 1, "{warnings:?}");
            assert_eq!(found[0]["query"], "group_list");
            assert_eq!(found[0]["failure"], failure);
            assert_eq!(found[0]["inspector"], "rpm");
            let message = found[0]["message"].as_str().unwrap();
            assert!(
                message.contains("dnf -C group list --installed"),
                "{message}"
            );
        }
    }

    /// A group info that fails leaves every group unverified and says why.
    #[test]
    fn failed_group_info_leaves_groups_unverified_with_a_coded_warning() {
        let exec = build_rpm_mock_executor()
            .with_command("dnf makecache", ok("Metadata cache created.\n"))
            .with_command(
                "env LC_ALL=C dnf -C group list --installed",
                ok(GROUP_LIST_WITH_ENVIRONMENT),
            )
            .with_command(
                "env LC_ALL=C dnf -C group info Container Management",
                exited(1),
            );
        let (rpm, warnings) = inspect_rpm(&exec);
        let groups = rpm.installed_groups.expect("groups were listed");
        assert!(
            groups
                .iter()
                .all(|g| g.membership == GroupMembership::Unverified)
        );
        let found = coded(&warnings, "dnf_query_failed");
        assert_eq!(found.len(), 1, "{warnings:?}");
        assert_eq!(found[0]["query"], "group_info");
    }

    /// `dnf makecache` failing or timing out runs no metadata query: the
    /// groups are unknown, each skipped query says why, and the refresh
    /// warning carries the failure.
    #[test]
    fn failed_makecache_skips_the_metadata_queries_and_warns() {
        for (result, failure) in [
            (
                exited(1),
                serde_json::json!({"kind": "exited", "exit_code": 1}),
            ),
            (
                inspectah_core::traits::executor::timed_out_result(
                    std::time::Duration::from_secs(120),
                    "dnf",
                    &["makecache"],
                ),
                serde_json::json!({"kind": "timed_out", "seconds": 120}),
            ),
        ] {
            let exec = build_rpm_mock_executor()
                .with_command("dnf makecache", result)
                .with_command(
                    "env LC_ALL=C dnf -C group list --installed",
                    ok(GROUP_LIST_WITH_ENVIRONMENT),
                );
            let (rpm, warnings) = inspect_rpm(&exec);
            assert_eq!(rpm.installed_groups, None);
            assert!(
                !exec.command_log().iter().any(|l| l.contains(" -C ")),
                "{:?}",
                exec.command_log()
            );
            let found = coded(&warnings, "dnf_metadata_refresh_failed");
            assert_eq!(found.len(), 1, "{warnings:?}");
            assert_eq!(found[0]["failure"], failure);
            let skipped = coded(&warnings, "dnf_query_failed");
            assert_eq!(skipped.len(), 1, "{warnings:?}");
            assert_eq!(skipped[0]["query"], "group_list");
            assert_eq!(
                skipped[0]["failure"],
                serde_json::json!({"kind": "refresh_did_not_finish"})
            );
            let message = skipped[0]["message"].as_str().unwrap();
            assert!(
                message.contains("skipped because the metadata refresh did not finish"),
                "{message}"
            );
        }
    }

    /// An installed environment is a set of groups, not a group: it is
    /// neither recorded nor asked about.
    #[test]
    fn environment_groups_are_not_recorded_as_groups() {
        let list = "Installed Environment Groups:\n   Minimal Install\n   Server\n\
                    Installed Groups:\n   Container Management\n\
                    Installed Language Groups:\n   Japanese Support [ja]\n";
        let exec = build_rpm_mock_executor()
            .with_command("dnf makecache", ok("Metadata cache created.\n"))
            .with_command("env LC_ALL=C dnf -C group list --installed", ok(list))
            .with_command_prefix(
                "env LC_ALL=C dnf -C group info",
                ok(CONTAINER_MANAGEMENT_INFO),
            );
        let (rpm, _) = inspect_rpm(&exec);
        let names: Vec<String> = rpm
            .installed_groups
            .expect("groups")
            .into_iter()
            .map(|g| g.name)
            .collect();
        assert_eq!(names, ["Container Management", "Japanese Support [ja]"]);
        let info: Vec<String> = exec
            .command_log()
            .into_iter()
            .filter(|line| line.contains(" group info "))
            .collect();
        assert_eq!(
            info,
            ["env LC_ALL=C dnf -C group info Container Management Japanese Support [ja]"]
        );

        // Only environments installed: no group at all.
        let only = build_rpm_mock_executor()
            .with_command("dnf makecache", ok("Metadata cache created.\n"))
            .with_command(
                "env LC_ALL=C dnf -C group list --installed",
                ok("Installed Environment Groups:\n   Minimal Install\n"),
            );
        assert_eq!(inspect_rpm(&only).0.installed_groups, Some(Vec::new()));
    }

    /// A dnf 4 host with the subscription-manager plugin installed and
    /// enabled.
    fn with_subscription_plugin(exec: MockExecutor) -> MockExecutor {
        dnf_metadata::with_plugin_module(exec, "python3.9")
            .with_file(
                "/etc/dnf/plugins/subscription-manager.conf",
                "[main]\nenabled=1\n",
            )
            .with_command("dnf --version", ok("4.14.0\n"))
    }

    /// The rpmdb answers of such a host, asked with the plugin disabled.
    fn plugin_host_rpmdb_answers(exec: MockExecutor) -> MockExecutor {
        with_subscription_plugin(exec)
            .with_command_prefix(
                "dnf --disableplugin=subscription-manager repoquery --installed --queryformat",
                ok("bash x86_64 baseos\nhttpd x86_64 appstream\n\
                    tzdata noarch baseos\nvim-enhanced x86_64 appstream\n"),
            )
            .with_command(
                "dnf --disableplugin=subscription-manager repoquery --userinstalled \
                 --queryformat %{name}.%{arch}\n",
                ok("httpd.x86_64\nvim-enhanced.x86_64\n"),
            )
            .with_command_prefix(
                "dnf --disableplugin=subscription-manager repoquery --requires",
                ok(""),
            )
    }

    /// The dnf calls in `exec`'s log.
    fn dnf_calls(exec: &MockExecutor) -> Vec<String> {
        exec.command_log()
            .into_iter()
            .filter(|l| l.starts_with("dnf ") || l.contains(" dnf "))
            .collect()
    }

    /// Where the plugin is installed, the rpmdb queries run with it
    /// disabled, and `makecache` and every metadata query keep it, so
    /// their repo selection is dnf's own.
    #[test]
    fn rpmdb_queries_disable_the_plugin_and_metadata_queries_keep_it() {
        let exec = plugin_host_rpmdb_answers(build_rpm_mock_executor())
            .with_command("dnf makecache", ok("Metadata cache created.\n"))
            .with_command(
                "env LC_ALL=C dnf -C group list --installed",
                ok(GROUP_LIST_WITH_ENVIRONMENT),
            )
            .with_command(
                "env LC_ALL=C dnf -C group info Container Management",
                ok(CONTAINER_MANAGEMENT_INFO),
            );
        let (rpm, _) = inspect_rpm(&exec);
        assert!(rpm.installed_groups.is_some_and(|g| g.len() == 1));
        let calls = dnf_calls(&exec);
        let (disabled, loaded): (Vec<&String>, Vec<&String>) = calls
            .iter()
            .partition(|l| l.contains("--disableplugin=subscription-manager"));
        assert!(
            disabled
                .iter()
                .all(|l| l.contains(" repoquery --installed ")
                    || l.contains(" repoquery --userinstalled ")
                    || l.contains(" repoquery --requires ")),
            "{disabled:?}"
        );
        assert!(
            disabled
                .iter()
                .any(|l| l.contains(" repoquery --installed ")),
            "{disabled:?}"
        );
        assert!(
            disabled
                .iter()
                .any(|l| l.contains(" repoquery --userinstalled ")),
            "{disabled:?}"
        );
        assert_eq!(
            loaded,
            [
                "dnf --version",
                "dnf makecache",
                "env LC_ALL=C dnf -C group list --installed",
                "env LC_ALL=C dnf -C group info Container Management",
            ]
        );
    }

    /// `makecache` runs before the repo files are read, so the captured
    /// `redhat.repo` is the one the plugin regenerated in it: a missing
    /// file it creates, or a stale one it rewrites.
    #[test]
    fn makecache_runs_before_the_repo_files_are_captured() {
        let exec = build_rpm_mock_executor()
            .with_command("dnf makecache", ok("Metadata cache created.\n"));
        inspect_rpm(&exec);
        let events = exec.event_log();
        let makecache = events
            .iter()
            .position(|e| e == "run: dnf makecache")
            .expect("makecache ran");
        let first_repo_read = events
            .iter()
            .position(|e| e.contains("/etc/yum.repos.d"))
            .expect("the repo files were read");
        assert!(makecache < first_repo_read, "{events:?}");
    }

    /// The plugin cannot reach its server, so every call that loads it
    /// hangs: the scan waits only for `makecache`'s budget, runs no
    /// metadata query, still reads the rpmdb, and says what is unknown.
    #[test]
    fn offline_plugin_host_waits_only_for_makecache() {
        let exec =
            plugin_host_rpmdb_answers(build_rpm_mock_executor()).with_subscription_plugin_offline();
        let (rpm, warnings) = inspect_rpm(&exec);

        assert_eq!(
            exec.simulated_time(),
            dnf_metadata::DNF_MAKECACHE_TIMEOUT,
            "{:?}",
            exec.command_budgets()
        );
        assert!(
            !exec.command_log().iter().any(|l| l.contains(" -C ")),
            "{:?}",
            exec.command_log()
        );
        // The rpmdb answered.
        assert!(!rpm.packages_added.is_empty());
        assert!(
            rpm.packages_added.iter().all(|p| !p.source_repo.is_empty()),
            "{:?}",
            rpm.packages_added
        );
        assert!(rpm.leaf_packages.is_some());
        // The metadata is unknown, and says so.
        assert_eq!(rpm.installed_groups, None);
        let refresh = coded(&warnings, "dnf_metadata_refresh_failed");
        assert_eq!(refresh.len(), 1, "{warnings:?}");
        assert_eq!(
            refresh[0]["failure"],
            serde_json::json!({"kind": "timed_out", "seconds": 120})
        );
        let skipped = coded(&warnings, "dnf_query_failed");
        assert_eq!(skipped.len(), 1, "{warnings:?}");
        assert_eq!(skipped[0]["failure"]["kind"], "refresh_did_not_finish");
        assert!(coded(&warnings, "dnf_source_repos_unknown").is_empty());
    }

    /// A cold refresh slower than the budget, from a slow mirror, loses the
    /// metadata answers with a warning: the cost of the shorter budget.
    #[test]
    fn cold_refresh_past_the_budget_leaves_the_groups_unknown() {
        let exec = build_rpm_mock_executor()
            .with_cold_dnf_cache()
            .with_slow_command(
                "dnf makecache",
                dnf_metadata::DNF_MAKECACHE_TIMEOUT + std::time::Duration::from_secs(10),
                ok("Metadata cache created.\n"),
            )
            .with_command(
                "env LC_ALL=C dnf -C group list --installed",
                ok(GROUP_LIST_WITH_ENVIRONMENT),
            );
        let (rpm, warnings) = inspect_rpm(&exec);
        assert_eq!(rpm.installed_groups, None);
        assert_eq!(coded(&warnings, "dnf_metadata_refresh_failed").len(), 1);
        assert_eq!(exec.simulated_time(), dnf_metadata::DNF_MAKECACHE_TIMEOUT);
    }

    /// Where the plugin is not installed, no call carries the flag; nor
    /// on dnf5 with the dnf 4 plugin's files present, since dnf5 has no
    /// `--disableplugin`.
    #[test]
    fn no_plugin_flag_without_the_plugin_or_on_dnf5() {
        let exec = build_rpm_mock_executor()
            .with_command("dnf makecache", ok("Metadata cache created.\n"));
        inspect_rpm(&exec);
        assert!(
            !exec
                .command_log()
                .iter()
                .any(|l| l.contains("--disableplugin")),
            "{:?}",
            exec.command_log()
        );
        let dnf5 = dnf_metadata::with_plugin_module(build_rpm_mock_executor(), "python3.14")
            .with_file(
                "/etc/dnf/plugins/subscription-manager.conf",
                "[main]\nenabled=1\n",
            )
            .with_command("dnf --version", ok("dnf5 version 5.2.8.1\n"));
        inspect_rpm(&dnf5);
        assert!(
            !dnf5
                .command_log()
                .iter()
                .any(|l| l.contains("--disableplugin")),
            "{:?}",
            dnf5.command_log()
        );
    }

    /// A source-repo query that fails even with the plugin disabled marks
    /// each package it asked for `LookupFailed`, not repo-less, and says
    /// so.
    #[test]
    fn failed_source_repo_query_marks_lookup_failed() {
        let timed_out = inspectah_core::traits::executor::timed_out_result(
            std::time::Duration::from_secs(30),
            "dnf",
            &["repoquery"],
        );
        let exec = with_subscription_plugin(build_rpm_mock_executor())
            .with_command_prefix(
                "dnf --disableplugin=subscription-manager repoquery --installed --queryformat",
                timed_out,
            )
            .with_command("dnf makecache", ok("Metadata cache created.\n"));
        let (rpm, warnings) = inspect_rpm(&exec);
        assert!(!rpm.packages_added.is_empty());
        assert!(rpm.packages_added.iter().all(|p| {
            p.source_repo.is_empty()
                && p.repo_attribution
                    == inspectah_core::types::repo::RepoAttribution::LookupFailed {
                        cause: inspectah_core::types::repo::LookupFailure::QueryFailed,
                    }
        }));
        let found = coded(&warnings, "dnf_source_repos_unknown");
        assert_eq!(found.len(), 1, "{warnings:?}");
        assert_eq!(
            found[0]["failure"],
            serde_json::json!({"kind": "timed_out", "seconds": 30})
        );
        let message = found[0]["message"].as_str().unwrap();
        assert!(message.contains("some added packages"), "{message}");
    }

    /// A metadata cache left by an earlier refresh, for one repo.
    fn with_stale_cache(exec: MockExecutor) -> MockExecutor {
        exec.with_dir(
            "/var/cache/dnf",
            vec!["baseos-1a2b3c4d5e6f7a8b", "expired_repos.json"],
        )
        .with_file(
            "/var/cache/dnf/baseos-1a2b3c4d5e6f7a8b/repodata/repomd.xml",
            "<repomd/>",
        )
    }

    /// When `makecache` does not finish, no metadata query runs, even
    /// with a metadata cache on disk that could answer them and whatever
    /// the plugin's configuration says: the groups are unknown, with the
    /// refresh warning and one skipped-query warning.
    #[test]
    fn failed_makecache_never_reads_a_stale_cache() {
        let confs = [
            None,
            Some("[main]\nenabled=1\n\ndisable_system_repos=0\n"),
            Some("[main]\nenabled=1\ndisable_system_repos=1\n"),
            Some("[main]\nenabled=0\n"),
        ];
        for conf in confs {
            for plugin in [false, true] {
                let mut exec = with_stale_cache(build_rpm_mock_executor())
                    .with_command("dnf makecache", exited(1));
                if plugin {
                    exec = plugin_host_rpmdb_answers(exec);
                }
                if let Some(conf) = conf {
                    exec = exec.with_file("/etc/dnf/plugins/subscription-manager.conf", conf);
                }
                for key in [
                    "env LC_ALL=C dnf -C group list --installed",
                    "env LC_ALL=C dnf --disableplugin=subscription-manager -C group list \
                     --installed",
                ] {
                    exec = exec.with_command(key, ok(GROUP_LIST_WITH_ENVIRONMENT));
                }
                let case = format!("plugin {plugin}, conf {conf:?}");
                let (rpm, warnings) = inspect_rpm(&exec);
                assert_eq!(rpm.installed_groups, None, "{case}");
                assert!(
                    !exec.command_log().iter().any(|l| l.contains(" -C ")),
                    "{case}: {:?}",
                    exec.command_log()
                );
                assert_eq!(
                    coded(&warnings, "dnf_metadata_refresh_failed").len(),
                    1,
                    "{case}"
                );
                assert_eq!(coded(&warnings, "dnf_query_failed").len(), 1, "{case}");
                assert!(coded(&warnings, "dnf_metadata_stale").is_empty(), "{case}");
            }
        }
    }

    /// The file-flags query's key in the mock.
    fn flags_query_key() -> String {
        format!("rpm -qa --queryformat {}", ghost::RPM_FILE_FLAGS_FORMAT)
    }

    /// The RPM section and degraded reason (if any) for one inspect run
    /// with the file-flags query answering `answer`.
    fn inspect_with_flags_answer(answer: ExecResult) -> (RpmSection, Option<String>) {
        let exec = build_rpm_mock_executor().with_command(&flags_query_key(), answer);
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: None,
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let (output, reason) = match RpmInspector::new().inspect(&ctx, &NullProgress) {
            Ok(output) => (output, None),
            Err(InspectorError::Degraded { partial, reason }) => (*partial, Some(reason)),
            Err(other) => panic!("unexpected inspector error: {other:?}"),
        };
        let SectionData::Rpm(rpm) = output.section else {
            panic!("expected SectionData::Rpm");
        };
        (rpm, reason)
    }

    #[test]
    fn ghost_paths_from_flags_query() {
        let records = "\
sssd-common  '/etc/sssd'
sssd-common cng '/etc/sssd/sssd.conf'
app g '/opt/app/state'
app g '/opt/app/cache'
app  '/opt/app/bin'
local g '/usr/local/share/app'
rpm g '/var/lib/rpm/rpmdb.sqlite'
authselect g '/etc/authselect'
";
        let (rpm, reason) = inspect_with_flags_answer(ExecResult {
            exit_code: 0,
            stdout: records.into(),
            stderr: String::new(),
        });
        assert_eq!(reason, None);
        assert_eq!(
            rpm.ghost_paths,
            BTreeSet::from(
                [
                    "/etc/authselect",
                    "/etc/sssd/sssd.conf",
                    "/opt/app/cache",
                    "/opt/app/state",
                    "/usr/local/share/app",
                ]
                .map(String::from)
            )
        );

        for (answer, expected) in [
            (
                ExecResult {
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: "error: rpmdb open failed".into(),
                },
                GHOST_PATHS_QUERY_FAILED,
            ),
            (
                ExecResult {
                    exit_code: 0,
                    stdout: "pkg g /etc/unquoted\n".into(),
                    stderr: String::new(),
                },
                GHOST_PATHS_QUERY_UNREADABLE,
            ),
        ] {
            let (rpm, reason) = inspect_with_flags_answer(answer);
            assert!(rpm.ghost_paths.is_empty());
            let reason = reason.expect("the section is degraded");
            assert!(reason.starts_with(expected), "{reason}");
            assert_eq!(reason.matches("file-flags").count(), 1, "{reason}");
        }
    }
}
