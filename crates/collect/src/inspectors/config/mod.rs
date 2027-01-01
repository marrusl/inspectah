use inspectah_core::types::symlink_allowlist::{crosses_tree_boundary, is_allowlisted};
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory};
pub(crate) mod admit;
mod audit_rules;
pub mod classify;
mod collector;
mod dnf_history;
pub(crate) mod ghost;
pub mod kernel_key_hints;
pub(crate) mod rhsm_proxy_port;
pub mod rpmva;
pub mod walk;

use collector::{Candidate, ConfigCollector};
use inspectah_core::redaction::CredentialStore;
use inspectah_core::traits::executor::{Executor, FileKind};
use inspectah_core::traits::inspector::{
    InspectionContext, Inspector, InspectorError, InspectorOutput, RpmState,
};
use inspectah_core::traits::progress::ProgressSink;
use inspectah_core::types::completeness::{InspectorId, SectionData, SourceSystemKind};
use inspectah_core::types::config::{
    ConfigFileEntry, ConfigFileKind, ConfigSection, UserUnitEnablement,
};
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::warnings::Warning;
use std::collections::HashSet;
use std::path::Path;
use walk::{
    DEFAULT_HTTPD_CERTIFICATE, DirectoryLink, dhcp_connection_paths, is_dev_artifact,
    is_excluded_unowned, is_excluded_unowned_path, is_never_carried_unowned, is_rpm_backup_copy,
    user_unit_enablement_link, walk_etc_recursive, walk_etc_with_reasons,
};

/// The directory the config inspector walks.
const ETC_DIR: &str = "/etc";

use super::modernization;

/// Maximum file size to read (256 KiB). A larger file is collected as a
/// `ContentNotCaptured` advisory and marks the section degraded, to prevent
/// memory bloat.
pub(crate) const MAX_CONFIG_FILE_SIZE: usize = 256 * 1024;

/// Config inspector: RPM-owned modified, unowned /etc files, orphaned configs.
///
/// For package-mode systems: uses rpm -Va output (from RpmState) to find
/// modified files, walks /etc to find unowned files, and cross-references
/// dnf history for orphan detection.
///
/// For ostree/bootc systems: diffs /usr/etc against /etc overlays.
pub struct ConfigInspector;

impl ConfigInspector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ConfigInspector {
    fn default() -> Self {
        Self::new()
    }
}

impl Inspector for ConfigInspector {
    fn id(&self) -> InspectorId {
        InspectorId::Config
    }

    fn applicable_to(&self) -> &[SourceSystemKind] {
        &[SourceSystemKind::PackageBased]
    }

    fn inspect(
        &self,
        ctx: &InspectionContext<'_>,
        progress: &dyn ProgressSink,
    ) -> Result<InspectorOutput, InspectorError> {
        use inspectah_core::types::progress::{MetricKind, ProgressEvent, StepId, StepOutcome};

        let rpm_state = match ctx.rpm_state {
            None => {
                return Err(InspectorError::Failed {
                    reason: "RPM prerequisite unavailable".into(),
                });
            }
            Some(state) => state,
        };

        let exec = ctx.executor;
        let inspector_id = InspectorId::Config;
        let mut warnings: Vec<Warning> = Vec::new();
        let mut collector = ConfigCollector::new(exec, ctx.ownership);

        // Branch for ostree/bootc systems
        if is_ostree_system(ctx.source_system) {
            run_ostree_config(exec, &mut collector);
            let (section, degraded_reasons) = collector.into_parts();
            let hints = kernel_key_hints::kernel_key_hints(&section.files);
            let output = InspectorOutput {
                section: SectionData::Config(section),
                warnings,
                redaction_hints: hints,
            };
            if !degraded_reasons.is_empty() {
                return Err(InspectorError::Degraded {
                    partial: Box::new(output),
                    reason: format!("config inspector degraded: {}", degraded_reasons.join("; ")),
                });
            }
            return Ok(output);
        }

        // Early exit if /etc doesn't exist (use read_dir since /etc is a directory)
        if exec.read_dir(Path::new("/etc")).is_err() && !exec.file_exists(Path::new("/etc")) {
            return Ok(InspectorOutput {
                section: SectionData::Config(ConfigSection::default()),
                warnings,
                redaction_hints: Vec::new(),
            });
        }

        // Detect crypto policy
        detect_crypto_policy(exec, &mut warnings);

        // Build DHCP exclusion set
        let dhcp_paths: HashSet<String> = dhcp_connection_paths(exec).into_iter().collect();

        // 1) RPM-owned modified files (from rpm -Va / verification_results).
        //    Files with only metadata changes (mtime, mode, etc.) are
        //    classified as RpmOwnedDefault and skipped — defaults don't
        //    belong in the snapshot, same as base-image packages.
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::ApplyingRpmVerification,
        });
        let mut rpm_va_paths: HashSet<String> = HashSet::new();
        let mut va_entries: Vec<(&str, &str, Option<&str>)> = Vec::new();
        // Without a completed `rpm -Va` no row is known; this branch then
        // collects nothing, and the walk below still skips owned paths.
        for entry in rpm_state.verification_results().unwrap_or_default() {
            if entry.path.starts_with("/etc") {
                rpm_va_paths.insert(entry.path.clone());
                va_entries.push((&entry.path, &entry.flags, entry.package.as_deref()));
            }
        }

        // Sort for deterministic output
        va_entries.sort_by(|a, b| a.0.cmp(b.0));

        for (path, flags, package) in &va_entries {
            if !exec.file_exists(Path::new(path)) {
                continue;
            }
            let located = match admit::locate(exec, path) {
                Ok(located) => located,
                Err(admit::Refusal::NotUnderEtc) => continue,
                Err(refusal) => {
                    warnings.push(refused_path_warning(path, &refusal));
                    continue;
                }
            };
            if located
                .spellings()
                .any(|p| dhcp_paths.contains(p) || is_selinux_fcontext_store_file(p))
            {
                continue;
            }
            if is_authselect_pam_link(exec, path, flags) {
                continue;
            }

            let kind = if is_rpm_owned_dev_null_link(exec, path, flags) {
                ConfigFileKind::RpmOwnedModified
            } else {
                classify_rpm_va_kind(flags)
            };

            // Default/unmodified configs don't belong in the snapshot.
            // Only modified (content-changed) RPM configs are migration-relevant.
            // Decided before any read: a row rpm reported only for its
            // metadata is never opened.
            if kind == ConfigFileKind::RpmOwnedDefault {
                continue;
            }

            let candidate = Candidate {
                package: *package,
                rpm_va_flags: Some(flags),
                ..Candidate::new(path, kind)
            };
            match collector.admit(candidate) {
                Ok(_) => {}
                Err(
                    admit::Unreadable::LinkLeavesEtc(target)
                    | admit::Unreadable::LinkToWithheld(target),
                ) => warnings.push(withheld_link_warning(path, &target)),
                Err(admit::Unreadable::Special | admit::Unreadable::NotAFile) => {}
            }
        }
        // A package link whose target rpm reports changed (`L`): the image
        // gets the package's target, so the scan names it, wherever it is.
        // A link to /dev/null under /etc is carried above as a mask, and
        // a PAM link to the file `authselect select` writes for it is
        // written again in the image.
        for entry in rpm_state.verification_results().unwrap_or_default() {
            let (path, flags) = (entry.path.as_str(), entry.flags.as_str());
            if !link_target_changed(flags)
                || (is_inside_etc(path) && is_rpm_owned_dev_null_link(exec, path, flags))
                || is_authselect_generated_pam_link(exec, path)
            {
                continue;
            }
            let target = exec.read_link(Path::new(path)).ok();
            warnings.push(repointed_package_link_warning(path, target.as_deref()));
        }
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::ApplyingRpmVerification,
            outcome: StepOutcome::Complete,
        });

        // 1b) `%ghost` files: owned, so the walk below skips them, and
        //     their content never verified, so rpm -Va above reports at
        //     most a metadata change, which it drops as unmodified.
        collect_ghost_configs(exec, rpm_state, &dhcp_paths, &mut collector, &mut warnings);
        authselect_edit_advisories(exec, rpm_state, &mut collector, &mut warnings);

        // 2) Unowned files: in /etc but not RPM-owned
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::WalkingFilesystem,
        });
        let mut links = Vec::new();
        let mut user_unit_links = Vec::new();
        match walk_etc_with_reasons(exec, "/etc", collector.degraded(), &mut links) {
            Ok(files) => {
                for rel_path in files {
                    let abs_path = format!("/etc/{rel_path}");

                    // Under a directory link, the file it names is
                    // outside /etc or withheld: not collected, and an
                    // unowned path is not named by a warning. Every
                    // exclusion below applies to both spellings.
                    let Ok(located) = admit::locate(exec, &abs_path) else {
                        continue;
                    };
                    // Skip already captured rpm -Va paths, and RPM-owned
                    // ones (not modified). The walk enters no directory
                    // link, so the walked spelling is the real path.
                    if rpm_va_paths.contains(&located.path)
                        || rpm_state.is_rpm_owned(Path::new(&located.path))
                    {
                        continue;
                    }
                    // A `systemctl --global enable` link to an admin user
                    // unit, kept until the walk is over and the unit
                    // file's own entry is known. Every other link in the
                    // user unit dependency directories is excluded below.
                    if let Some((enablement, target)) =
                        user_unit_enablement_link(exec, &located.path)
                    {
                        user_unit_links.push(HeldUserUnitLink {
                            path: located.path,
                            enablement,
                            target,
                        });
                        continue;
                    }
                    // Also resolve symlinks: a file discovered at
                    // /etc/ssl/certs/ca-bundle.crt may be a symlink to
                    // /etc/pki/tls/certs/ca-bundle.crt — RPM owns the
                    // target path, not the symlink path.
                    if is_rpm_owned_via_symlink(exec, rpm_state, &abs_path) {
                        continue;
                    }
                    // Never open a FIFO, socket or device, before any
                    // check below reads the file.
                    if admit::readable(exec, &abs_path) == Err(admit::Unreadable::Special) {
                        continue;
                    }
                    // Skip excluded unowned files, and rpm's backup
                    // copies, which only the orphan pass may take.
                    if is_refused_unowned(exec, &located, &dhcp_paths)
                        || located.spellings().any(is_rpm_backup_copy)
                    {
                        continue;
                    }

                    // Cross-tree symlink detection: advisories for symlinks
                    // that cross /etc→/var or /etc→/usr boundaries
                    if exec.read_link(Path::new(&abs_path)).is_ok() {
                        match exec.resolve_final_target(Path::new(&abs_path)) {
                            Err(_) => {
                                collector.admit_advisory(
                                    Candidate::new(&abs_path, ConfigFileKind::Unowned),
                                    Disposition::Informational {
                                        advisory: Some(ReportAdvisory::new(
                                            AdvisoryType::CrossTreeSymlink,
                                            "Broken cross-tree symlink",
                                        )),
                                    },
                                );
                                continue;
                            }
                            Ok(resolved) => {
                                let resolved_str = resolved.to_string_lossy();
                                if admit::is_authselect_profile_link(&abs_path, &resolved_str) {
                                    // Collected below with the content
                                    // it resolves to.
                                } else if is_allowlisted(&abs_path, &resolved_str) {
                                    continue;
                                } else if let Some(rationale) =
                                    crosses_tree_boundary(&abs_path, &resolved_str)
                                {
                                    collector.admit_advisory(
                                        Candidate::new(&abs_path, ConfigFileKind::Unowned),
                                        Disposition::Informational {
                                            advisory: Some(ReportAdvisory::new(
                                                AdvisoryType::CrossTreeSymlink,
                                                rationale,
                                            )),
                                        },
                                    );
                                    continue;
                                }
                            }
                        }
                    }

                    let candidate = Candidate::new(&abs_path, ConfigFileKind::Unowned);
                    match collector.admit(candidate.clone()) {
                        Ok(_) => {}
                        Err(admit::Unreadable::LinkLeavesEtc(_)) => collector.admit_advisory(
                            candidate,
                            Disposition::Informational {
                                advisory: Some(ReportAdvisory::new(
                                    AdvisoryType::CrossTreeSymlink,
                                    LINK_LEAVES_ETC_RATIONALE,
                                )),
                            },
                        ),
                        // The target is collected, or excluded, under its
                        // own path.
                        Err(
                            admit::Unreadable::LinkToWithheld(_)
                            | admit::Unreadable::Special
                            | admit::Unreadable::NotAFile,
                        ) => {}
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                collector
                    .degraded()
                    .push(format!("permission denied during /etc walk: {e}"));
            }
            Err(_) => {
                // /etc walk failed for other reasons — continue with what we have
            }
        }
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::WalkingFilesystem,
            outcome: StepOutcome::Complete,
        });

        // 3) Orphaned configs from removed packages
        progress.emit(ProgressEvent::StepStarted {
            inspector: inspector_id,
            step: StepId::ClassifyingConfigs,
        });
        detect_orphaned_configs(
            exec,
            rpm_state,
            &rpm_va_paths,
            &dhcp_paths,
            &mut collector,
            &mut warnings,
        );
        admit_user_unit_enablements(&mut collector, user_unit_links);

        // 4) Modernization advisories: upgrade existing entries or add new
        //    ones. A withheld row stays withheld, and a machine-state
        //    entry keeps its disposition ([`with_modernization`]).
        if let Some(major) = modernization::os_major_version(ctx.source_system) {
            for (path, disposition) in modernization::check_modernization_patterns(exec, major) {
                if collector.is_withheld(&path) {
                    continue;
                }
                if let Some(existing) = collector.entry_mut(&path) {
                    existing.disposition = with_modernization(existing, disposition);
                } else {
                    collector.admit_advisory(
                        Candidate::new(&path, ConfigFileKind::Unowned),
                        disposition,
                    );
                }
            }
        }

        // The walk enters no directory link, so nothing behind one is
        // carried under the link's name. A link a package ships gets no
        // notice: the package puts it in the image, and a target outside
        // /etc is runtime or package data. A link no package ships gets
        // one: out of /etc, nothing behind it is carried; inside /etc, the
        // image lacks the link, so the notice says how much was carried.
        warnings.extend(links.iter().filter_map(|link| {
            if rpm_state.is_rpm_owned(Path::new(&link.path)) {
                return None;
            }
            if !is_inside_etc(&link.target) {
                return Some(directory_link_warning(link, None));
            }
            if is_excluded_unowned_path(&link.path) {
                return None;
            }
            let below = format!("{}/", link.target);
            let carried = collector
                .files()
                .iter()
                .filter(|f| f.path.starts_with(&below) && f.disposition.is_included())
                .count();
            Some(directory_link_warning(link, Some(carried)))
        }));
        warnings.extend(default_certificate_warning(exec, &collector));
        warnings.extend(nsswitch_warning(exec, &collector));

        let (section, degraded_reasons) = collector.into_parts();
        let hints = kernel_key_hints::kernel_key_hints(&section.files);

        // Emit count of all config files found (modified + unowned + orphaned)
        progress.emit(ProgressEvent::Metric {
            inspector: inspector_id,
            kind: MetricKind::ConfigsModified,
            value: section.files.len() + section.withheld.len(),
        });
        progress.emit(ProgressEvent::StepFinished {
            inspector: inspector_id,
            step: StepId::ClassifyingConfigs,
            outcome: StepOutcome::Complete,
        });

        // Check for degraded state
        if !degraded_reasons.is_empty() {
            let reason = format!("config inspector degraded: {}", degraded_reasons.join("; "));
            return Err(InspectorError::Degraded {
                partial: Box::new(InspectorOutput {
                    section: SectionData::Config(section),
                    warnings,
                    redaction_hints: hints,
                }),
                reason,
            });
        }

        Ok(InspectorOutput {
            section: SectionData::Config(section),
            warnings,
            redaction_hints: hints,
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Why the ghost-file query was not answered, for the degraded reason.
const GHOST_QUERY_FAILED: &str =
    "rpm file-flags query failed, so edits to %ghost files under /etc were not checked";

/// What the degraded reason says when the query's output is not the
/// format it asked for; the parse error follows.
const GHOST_QUERY_UNREADABLE: &str = "rpm file-flags query output could not be read, so edits to \
     %ghost files under /etc were not checked";

/// The scan warning for a ghost path holding a control character.
const GHOST_PATH_REFUSED: &str = "is a %ghost file under /etc whose name holds a control \
     character; it was not read and is not carried";

/// The `%ghost` branch (`ghost.rs`): the ghost files under `/etc` that
/// are general configuration no other section owns, collected as modified
/// owned configs with their content.
///
/// A ghost file's package ships no content, so whatever the file holds
/// was written on the host: by an admin, or by a tool such as authselect.
/// The kind is `RpmOwnedModified` with no `rpm_va_flags`, since rpm did
/// not verify its content.
///
/// Skipped, in order: a path an earlier branch already collected (an
/// `rpm -Va` row with a content flag). A path `rpm -Va` reported only
/// for its metadata is not skipped: that branch drops such a row as
/// unmodified, and for a ghost file the metadata is all rpm checks, so
/// the row says nothing about the content. Then a path that is
/// not a regular file by `lstat` ([`Executor::file_kind`]): absent, a
/// symlink (its state is the link, not content), a directory (`%ghost
/// %dir`), or a FIFO, socket or device, which is never opened because
/// opening a FIFO with no writer blocks. Then a path [`admit::locate`]
/// refuses, a scan warning: a directory above it is a link that does not
/// resolve, or names a file outside `/etc` or one the section withholds.
/// Then every path, in its normalized spelling,
/// [`ghost::classify_ghost`] does not call [`ghost::GhostClass::Config`]:
/// a file another section records (fstab, crypttab, the `*.repo` files
/// the repos section reads, the SELinux config, the account databases,
/// the locale), a machine-state member, a file the host generates, or a
/// keymap file the locale item decides. A credential by path is never
/// opened and is withheld with a scan warning naming it.
/// `/etc/audit/audit.rules` is skipped when the audit loader units are
/// exactly as packaged, verified by a completed `rpm -Va`, so `augenrules`
/// writes it, and otherwise carried with a scan warning
/// ([`audit_rules::source`]). Then the unowned walk's
/// exclusions that need the host (`is_excluded_unowned`'s unit-link
/// test, DHCP connections), on both spellings of a path under a
/// directory link, which is collected at the spelling it was found by.
/// Last, once read, a file whose content is a keytab or a whole-file
/// private key (`ghost::is_credential_content`) is dropped before the
/// content is kept, with the same warning.
///
/// When the machine-state class lands, the member skip goes and each
/// surviving candidate goes through `ConfigCollector::admit` with
/// `kind: RpmOwnedModified`, `package: Some(..)` and `rpm_va_flags: None`
/// in place of the `section.files.push` here, so this branch and every
/// other one share the class's single admission point.
///
/// A ghost path holding a control character is not read and becomes a
/// scan warning ([`ghost::GhostQuery::refused`]). Output that is not the
/// query's record format degrades the section, and nothing in it is
/// collected.
///
/// No `/etc` path is RPM-owned when `owned_paths` is empty, so the query
/// is not run then.
fn collect_ghost_configs(
    exec: &dyn Executor,
    rpm_state: &RpmState,
    dhcp_paths: &HashSet<String>,
    collector: &mut ConfigCollector<'_>,
    warnings: &mut Vec<Warning>,
) {
    if rpm_state.owned_paths().is_empty() {
        return;
    }
    let result = exec.run(
        "rpm",
        &["-qa", "--queryformat", ghost::RPM_FILE_FLAGS_FORMAT],
    );
    if !result.success() {
        collector.degraded().push(GHOST_QUERY_FAILED.to_string());
        return;
    }
    let query = match ghost::parse_ghost_files(&result.stdout) {
        Ok(query) => query,
        Err(error) => {
            collector
                .degraded()
                .push(format!("{GHOST_QUERY_UNREADABLE} ({error})"));
            return;
        }
    };
    for path in &query.refused {
        warnings.push(Warning {
            inspector: "config".into(),
            message: format!("{path:?} {GHOST_PATH_REFUSED}"),
            ..Default::default()
        });
    }
    for ghost in query.files {
        let requested = ghost.path.as_str();
        if collector.contains(requested)
            || !matches!(exec.file_kind(Path::new(requested)), Ok(FileKind::Regular))
        {
            continue;
        }
        let located = match admit::locate(exec, requested) {
            Ok(located) => located,
            Err(refusal) => {
                warnings.push(refused_path_warning(requested, &refusal));
                continue;
            }
        };
        let path = located.path.as_str();
        match ghost::classify_ghost(path) {
            // A class member goes to the collector, which withholds it or
            // records it as a machine-state entry.
            ghost::GhostClass::Config | ghost::GhostClass::MachineState => {}
            ghost::GhostClass::AuditRules => match audit_rules::source(
                exec,
                &query.packaged_units,
                rpm_state.verification_results(),
            ) {
                audit_rules::Source::Augenrules => continue,
                audit_rules::Source::Carried(reason) => {
                    warnings.push(Warning {
                        inspector: "config".into(),
                        message: format!("{requested} {AUDIT_RULES_UNCERTAIN} ({reason})."),
                        ..Default::default()
                    });
                }
            },
            ghost::GhostClass::OwnedBy(_)
            | ghost::GhostClass::Generated
            | ghost::GhostClass::Deferred => continue,
        }
        if located
            .spellings()
            .any(|p| is_excluded_unowned(exec, p) || dhcp_paths.contains(p))
        {
            continue;
        }

        let _ = collector.admit(Candidate {
            read: path,
            package: Some(&ghost.package),
            ..Candidate::new(requested, ConfigFileKind::RpmOwnedModified)
        });
    }
}

/// The rationale stored on a user unit enablement link's advisory.
const USER_UNIT_ENABLEMENT_RATIONALE: &str = "systemctl --global enable made this link to an \
     administrator's user unit; the image runs the same command when the unit file is carried.";

/// A `systemctl --global enable` link the walk held back from the
/// dependency directory globs until the section's rows are known.
struct HeldUserUnitLink {
    /// The link's own path.
    path: String,
    enablement: UserUnitEnablement,
    /// The candidate unit file the link's chain ends at.
    target: String,
}

/// Record each user unit enablement link that points at the file its
/// unit loads from ([`ConfigSection::user_unit_file`]), when that file is
/// an entry the section carries as a file: an unowned or modified admin
/// unit in `/etc/systemd/user` whose content was captured. A link to the
/// template while a concrete instance file exists, or to a file the
/// section withheld, could not read or holds only as an advisory, is
/// dropped, as the dependency directory globs drop every other link.
/// Nothing is read here: the file's entry already decided that.
///
/// [`ConfigSection::user_unit_file`]: inspectah_core::types::config::ConfigSection::user_unit_file
fn admit_user_unit_enablements(collector: &mut ConfigCollector<'_>, links: Vec<HeldUserUnitLink>) {
    for link in links {
        let file = collector.section().user_unit_file(&link.enablement);
        if file != link.target {
            continue;
        }
        let file_carried = collector
            .files()
            .iter()
            .any(|f| f.path == file && f.content_captured() && !f.disposition.is_advisory());
        if !file_carried {
            continue;
        }
        collector.admit_advisory(
            Candidate::new(&link.path, ConfigFileKind::Unowned),
            Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    AdvisoryType::UserUnitEnablement,
                    USER_UNIT_ENABLEMENT_RATIONALE,
                )),
            },
        );
    }
}

/// The start of the scan warning for a packaged path refused by
/// [`admit::locate`]; the path comes first and the reason follows.
const PATH_REFUSED: &str = "was not read and is not carried:";

/// Why a path under a directory link was refused, after the file it
/// names.
const ALIAS_TO_WITHHELD: &str = "is a generated file, or a file another section records, so it \
     is left out under either name";

/// The scan warning for a modified packaged file that is a link to a file
/// this section does not carry; the path and the target come first.
const LINKED_FILE_WITHHELD: &str = "which is outside /etc, a generated file, or a file another \
     section records, so it was not read and is not carried.";

/// The scan warning when `/etc/audit/audit.rules` is carried although the
/// scan could not tell whether the host writes it again; the path comes
/// first and the reason follows.
const AUDIT_RULES_UNCERTAIN: &str = "is carried as it is on the host, because the scan could not \
     establish whether augenrules writes it from /etc/audit/rules.d. In an image where augenrules \
     loads the audit rules, it writes this file again at every audit start, so keep rules that \
     must survive in /etc/audit/rules.d";

/// Why a walked link whose target is outside `/etc` carries no content.
const LINK_LEAVES_ETC_RATIONALE: &str = "Symlink points outside /etc: its target was not read and \
     is not carried. Recreate the link in the image if it is needed.";

/// The scan warning naming a packaged path [`admit::locate`] refused and
/// why. It names paths only, never content.
fn refused_path_warning(path: &str, refusal: &admit::Refusal) -> Warning {
    let reason = match refusal {
        admit::Refusal::NotUnderEtc => "it is not a path under /etc".to_string(),
        admit::Refusal::UnresolvedAncestor => {
            "a directory above it could not be resolved (a dangling or looping symbolic link, \
             or one that could not be read)"
                .to_string()
        }
        admit::Refusal::AliasLeavesEtc(physical) => format!(
            "a directory above it is a symbolic link, and the file it names, {physical}, is \
             outside /etc"
        ),
        admit::Refusal::AliasToWithheld(physical) => format!(
            "a directory above it is a symbolic link, and the path or the file it names, \
             {physical}, {ALIAS_TO_WITHHELD}"
        ),
    };
    Warning {
        inspector: "config".into(),
        message: format!("{path} {PATH_REFUSED} {reason}."),
        ..Default::default()
    }
}

/// Whether `path` is `/etc` or below it.
fn is_inside_etc(path: &str) -> bool {
    path == ETC_DIR || path.starts_with(&format!("{ETC_DIR}/"))
}

/// The scan warning for a directory link the walk did not enter: for a
/// link inside `/etc`, `carried` is how many included entries the section
/// holds under its target; `None` for a link out of `/etc`.
fn directory_link_warning(link: &DirectoryLink, carried: Option<usize>) -> Warning {
    let (path, target) = (&link.path, &link.target);
    let message = match carried {
        None => format!(
            "{path} is a link to {target}, outside /etc: the files behind it are not carried."
        ),
        Some(0) => format!(
            "{path} is a link to {target}: no file under it is carried, and neither is the link."
        ),
        Some(n) => format!(
            "{path} is a link to {target}: {n} {} under it {} carried at {target}, and the link \
             is not. Recreate it in the image if it is needed.",
            if n == 1 { "file" } else { "files" },
            if n == 1 { "is" } else { "are" },
        ),
    };
    Warning {
        inspector: "config".into(),
        message,
        ..Default::default()
    }
}

/// What the scan warning says of [`DEFAULT_HTTPD_CERTIFICATE`]; the path
/// comes first.
const DEFAULT_CERTIFICATE_LEFT_OUT: &str = "is not carried. If httpd made this certificate \
     itself, do nothing: the image makes a new certificate and key when httpd first starts. If \
     you put your own certificate there, deliver it together with its private key when you \
     deploy a machine, because the scan does not carry the key either.";

/// The scan warning for a default `httpd` certificate on the host that the
/// section does not hold. The path alone cannot tell the generated
/// certificate from a site's own, so the warning covers both.
fn default_certificate_warning(
    exec: &dyn Executor,
    collector: &ConfigCollector<'_>,
) -> Option<Warning> {
    (exec.file_exists(Path::new(DEFAULT_HTTPD_CERTIFICATE))
        && !collector.contains(DEFAULT_HTTPD_CERTIFICATE))
    .then(|| Warning {
        inspector: "config".into(),
        message: format!("{DEFAULT_HTTPD_CERTIFICATE} {DEFAULT_CERTIFICATE_LEFT_OUT}"),
        ..Default::default()
    })
}

/// The name service switch configuration.
const NSSWITCH_CONF: &str = "/etc/nsswitch.conf";

/// The NSS source that reads `/usr/lib/passwd` and `/usr/lib/group`, where
/// the bootc bases keep most of their accounts.
const ALTFILES: &str = "altfiles";

/// The databases whose accounts the bases keep there.
const ALTFILES_DATABASES: [&str; 2] = ["passwd", "group"];

/// How to keep the image's accounts visible, in both warnings about
/// [`NSSWITCH_CONF`].
const ALTFILES_FIX: &str = "for example passwd: files altfiles systemd. Without it, the image \
     does not find the accounts its base keeps in /usr/lib/passwd and /usr/lib/group, and the \
     build or a service can fail";

/// The scan warning for an [`NSSWITCH_CONF`] kept outside authselect:
/// carried without `altfiles`, or not carried at all. On RHEL 9 glibc owns
/// the file and `rpm -V` does not report a change to it, so no branch
/// collects it, and the scan cannot tell whether it was changed. None when
/// the file is a link, as authselect makes it, or when a profile is
/// selected: [`authselect_edit_advisories`] covers a hand edit there.
fn nsswitch_warning(exec: &dyn Executor, collector: &ConfigCollector<'_>) -> Option<Warning> {
    use inspectah_core::types::config::AUTHSELECT_CONF_PATH;

    if !matches!(
        exec.file_kind(Path::new(NSSWITCH_CONF)),
        Ok(FileKind::Regular)
    ) || exec.file_exists(Path::new(AUTHSELECT_CONF_PATH))
    {
        return None;
    }
    let message = match collector.files().iter().find(|f| f.path == NSSWITCH_CONF) {
        Some(entry) if entry.disposition.is_included() && entry.content_captured() => {
            let lacking: Vec<String> = ALTFILES_DATABASES
                .iter()
                .filter(|database| !reads_altfiles(&entry.content, database))
                .map(|database| format!("{database}:"))
                .collect();
            if lacking.is_empty() {
                return None;
            }
            format!(
                "{NSSWITCH_CONF} is carried as it is on the host, and it has no {ALTFILES} for \
                 {}. Add {ALTFILES} after files there before you build the image, {ALTFILES_FIX}.",
                lacking.join(" and ")
            )
        }
        Some(_) => return None,
        None => format!(
            "{NSSWITCH_CONF} is not carried, and the image uses its own. On this host authselect \
             does not manage the file, so it can hold changes made by hand, which the scan cannot \
             check. To keep such changes, add the file to the image yourself, with {ALTFILES} \
             after files for passwd: and group:, {ALTFILES_FIX}."
        ),
    };
    Some(Warning {
        inspector: "config".into(),
        message,
        ..Default::default()
    })
}

/// Whether an `nsswitch.conf` names `altfiles` as a source of `database`.
/// A database with no line reads only glibc's default sources.
fn reads_altfiles(content: &str, database: &str) -> bool {
    content
        .lines()
        .filter_map(|line| line.split('#').next()?.split_once(':'))
        .any(|(name, sources)| {
            name.trim() == database && sources.split_whitespace().any(|s| s == ALTFILES)
        })
}

/// Where the readLink flag `L` sits in an `rpm -Va` flags field
/// (`SM5DLUGTP`).
const RPM_VA_LINK_FLAG: usize = 4;

/// Whether `rpm -Va` reports the target of a package's link changed.
fn link_target_changed(flags: &str) -> bool {
    flags.as_bytes().get(RPM_VA_LINK_FLAG) == Some(&b'L')
}

/// The scan warning for a package link whose target was changed on the
/// host; `target` is the host's target when it could be read.
fn repointed_package_link_warning(path: &str, target: Option<&str>) -> Warning {
    let changed = match target {
        Some(target) => format!("its target was changed on the host, to {target}."),
        None => "its target was changed on the host.".to_string(),
    };
    Warning {
        inspector: "config".into(),
        message: format!(
            "{path} is a link a package ships, and {changed} The image gets the package's link \
             target: recreate the host's link in the image if it is needed."
        ),
        ..Default::default()
    }
}

fn withheld_link_warning(path: &str, target: &str) -> Warning {
    Warning {
        inspector: "config".into(),
        message: format!("{path} is a symbolic link to {target}, {LINKED_FILE_WITHHELD}"),
        ..Default::default()
    }
}

/// Why a file authselect generates is an advisory and not copied.
const AUTHSELECT_EDITED_RATIONALE: &str = "This file differs from what authselect generates for the \
     selected profile, so it was changed outside authselect. The image runs authselect select, \
     which writes it again from the profile, so the change is not carried. To keep it, put it in a \
     custom profile (authselect create-profile), or for nsswitch, in \
     /etc/authselect/user-nsswitch.conf.";

/// The scan warning when `authselect check` reports a changed
/// configuration and no file is found to name.
const AUTHSELECT_EDITED_WARNING: &str = "authselect check reports the authentication configuration \
     was changed outside authselect, without naming the files. The image runs authselect select, \
     which writes those files again from the profile, so the change is not carried.";

/// The scan warning when the generated files could not be checked; the
/// reasons follow.
const AUTHSELECT_UNCHECKED_WARNING: &str = "The files authselect generates could not all be \
     checked for hand edits. The image runs authselect select, which writes them again from the \
     profile, so compare them with authselect test on the host before relying on the image";

/// When the selected authselect profile is collected, find every file
/// authselect generates that was changed outside it, and make each an
/// advisory: the export renders the profile as an `authselect select`
/// line, which writes those files again, so a hand edit to one is lost
/// and must be named. Two sources, since neither is enough alone:
///
/// - `authselect check`, for a changed mode, owner or link, which it
///   names on both releases, and content on 1.2.6;
/// - for each generated file under `/etc/authselect/` that is a regular
///   file, its content against what `authselect test` prints for the
///   recorded profile and features ([`ghost::AUTHSELECT_GENERATED`]),
///   because authselect 1.5.2's check passes a content edit.
///
/// An entry already collected at a named path (the ghost branch collects
/// `/etc/nsswitch.conf` when it is a regular file, for one) becomes the
/// advisory, so the export does not copy a file over what `authselect
/// select` writes. A check that reports a change but no file is found
/// is a scan warning, and so is a check or a comparison that could not
/// run ([`ghost::AuthselectCheck::Failed`]): an unknown is never read
/// as clean.
fn authselect_edit_advisories(
    exec: &dyn Executor,
    rpm_state: &RpmState,
    collector: &mut ConfigCollector<'_>,
    warnings: &mut Vec<Warning>,
) {
    use inspectah_core::types::config::AUTHSELECT_CONF_PATH;

    let Some(selection) = collector
        .files()
        .iter()
        .find(|f| f.path == AUTHSELECT_CONF_PATH)
        .map(|f| f.content.clone())
    else {
        return;
    };
    let mut edited: Vec<String> = Vec::new();
    let mut unchecked: Vec<String> = Vec::new();
    let mut check_said_edited = false;

    let check = exec.run("authselect", &["check"]);
    match ghost::parse_authselect_check(check.exit_code, &check.stdout, &check.stderr) {
        ghost::AuthselectCheck::Valid => {}
        ghost::AuthselectCheck::Edited { paths } => {
            check_said_edited = true;
            edited.extend(paths);
        }
        ghost::AuthselectCheck::Failed { exit_code } => {
            unchecked.push(format!(
                "authselect check exited {exit_code} without naming a file"
            ));
        }
    }

    match ghost::selection_args(&selection) {
        None => unchecked.push(format!(
            "{AUTHSELECT_CONF_PATH} does not name a profile and features authselect test can take"
        )),
        Some(selection) => {
            for (path, option) in ghost::AUTHSELECT_GENERATED {
                if !matches!(exec.file_kind(Path::new(path)), Ok(FileKind::Regular))
                    || admit::locate(exec, path).is_err()
                {
                    continue;
                }
                let Ok(on_host) = exec.read_file(Path::new(path)) else {
                    unchecked.push(format!("{path} could not be read"));
                    continue;
                };
                let mut args = vec!["test", *option];
                args.extend(selection.iter().copied());
                let expected = exec.run("authselect", &args);
                match ghost::test_body(&expected.stdout) {
                    Some(body) if expected.success() => {
                        if body != ghost::generated_body(&on_host) {
                            edited.push(path.to_string());
                        }
                    }
                    _ => unchecked.push(format!(
                        "authselect test {option} exited {}",
                        expected.exit_code
                    )),
                }
            }
        }
    }

    if !unchecked.is_empty() {
        warnings.push(Warning {
            inspector: "config".into(),
            message: format!("{AUTHSELECT_UNCHECKED_WARNING} ({}).", unchecked.join("; ")),
            ..Default::default()
        });
    }
    let mut seen = HashSet::new();
    edited.retain(|path| {
        path != AUTHSELECT_CONF_PATH && path.starts_with("/etc/") && seen.insert(path.clone())
    });
    if edited.is_empty() {
        if check_said_edited {
            warnings.push(Warning {
                inspector: "config".into(),
                message: AUTHSELECT_EDITED_WARNING.into(),
                ..Default::default()
            });
        }
        return;
    }
    let advisory = || Disposition::Informational {
        advisory: Some(ReportAdvisory::new(
            AdvisoryType::Modernization,
            AUTHSELECT_EDITED_RATIONALE,
        )),
    };
    for path in edited {
        if collector.is_withheld(&path) {
            continue;
        }
        if let Some(existing) = collector.entry_mut(&path) {
            existing.disposition = with_modernization(existing, advisory());
            continue;
        }
        if !matches!(exec.file_kind(Path::new(&path)), Ok(FileKind::Regular))
            || admit::locate(exec, &path).is_err()
        {
            continue;
        }
        let kind = if rpm_state.is_rpm_owned(Path::new(&path)) {
            ConfigFileKind::RpmOwnedModified
        } else {
            ConfigFileKind::Unowned
        };
        let package = rpm_state
            .package_for_path(Path::new(&path))
            .map(|p| p.name.clone());
        let candidate = Candidate {
            package: package.as_deref(),
            ..Candidate::new(&path, kind)
        };
        if let Ok(Some(entry)) = collector.admit(candidate) {
            entry.disposition = with_modernization(entry, advisory());
        }
    }
}

/// `file_contexts.local`/`file_contexts.subs` under the SELinux policy
/// store are derived policy-store state collected as typed `FcontextRule`s
/// (see `inspectors::selinux::collect_fcontext_rules`), not config. The
/// unowned-file walk already excludes them via `UNOWNED_EXCLUDE_GLOBS`
/// (`contexts/files/*`), but `rpm -Va` can also report them as a modified
/// owned file (they are `rpm_owned_modified` on a host where policycoreutils
/// owns them), which takes the separate code path above and needs its own
/// skip.
fn is_selinux_fcontext_store_file(path: &str) -> bool {
    path.starts_with("/etc/selinux/")
        && (path.ends_with("/contexts/files/file_contexts.local")
            || path.ends_with("/contexts/files/file_contexts.subs"))
}

/// Classify an RPM-verified config file as Modified or Default based on
/// verification flags.
///
/// `rpm -Va` flags: `S.5....T.` where each position indicates a change:
///   S=Size, M=Mode, 5=digest, D=Device, L=readLink, U=User, G=Group,
///   T=mTime, P=caPabilities.
///
/// Files with content changes (digest `5` or size `S`) are genuinely
/// modified. Files with only metadata changes (mtime, group, mode, etc.)
/// are typically scriptlet-regenerated defaults that match the package's
/// intended state — classified as RpmOwnedDefault so the attention system
/// treats them as Routine instead of NeedsReview.
fn classify_rpm_va_kind(flags: &str) -> ConfigFileKind {
    if inspectah_core::types::rpm::rpm_va_content_changed(flags) {
        ConfigFileKind::RpmOwnedModified
    } else {
        ConfigFileKind::RpmOwnedDefault
    }
}

/// Symlink-aware RPM ownership check.
///
/// If the file at `path` is a symlink, resolves the full chain and checks
/// whether the *target* path is RPM-owned. This catches cases like
/// `/etc/ssl/certs/ca-bundle.crt` -> `/etc/pki/tls/certs/ca-bundle.crt`
/// where RPM owns the target but not the symlink path.
///
/// Returns `false` if the path is not a symlink or resolution fails.
fn is_rpm_owned_via_symlink(exec: &dyn Executor, rpm_state: &RpmState, path: &str) -> bool {
    // Only check paths that are actually symlinks.
    if exec.read_link(Path::new(path)).is_err() {
        return false;
    }
    if let Ok(resolved) = exec.resolve_final_target(Path::new(path)) {
        rpm_state.is_rpm_owned(&resolved)
    } else {
        false
    }
}

/// Directory holding the authselect profile files the `/etc/pam.d/` links
/// point at.
const AUTHSELECT_PREFIX: &str = "/etc/authselect/";

/// Directory the authselect-managed PAM links live in.
const PAM_D_PREFIX: &str = "/etc/pam.d/";

/// The PAM file authselect 1.5 (RHEL 10) writes beside the ones in
/// [`ghost::AUTHSELECT_GENERATED`], and links `/etc/pam.d/switchable-auth`
/// to. No package owns either path, so the unowned walk reaches the link.
/// The file is the `authselect_switchable` machine-state member; it is not
/// in `AUTHSELECT_GENERATED` because that list also drives an `authselect
/// test` comparison, which has not been measured for this file.
const AUTHSELECT_SWITCHABLE_AUTH: &str = "/etc/authselect/switchable-auth";

/// § 3.6's authselect rule: an `rpm -Va` entry under `/etc/pam.d/` whose
/// only flag is `L` is an RPM-owned symlink whose target changed. When that
/// target resolves under `/etc/authselect/` it is not a local PAM
/// customization: the customization is the authselect profile, which the
/// `%ghost` branch collects from `/etc/authselect/authselect.conf` and the
/// export carries as an `authselect select` line. Classifying
/// the link as a modified config would carry the same content twice, under
/// a path the target system regenerates.
///
/// On a host running authselect this is the state of `system-auth`,
/// `password-auth`, `fingerprint-auth`, `smartcard-auth` and `postlogin`.
///
/// Reachability, measured rather than assumed: `classify_rpm_va_kind` reads
/// only the size and digest columns, so a flags string whose only flag is
/// `L` is already `RpmOwnedDefault` and already dropped a few lines below
/// this call. This rule is therefore a guard on the classification rather
/// than the filter that does the work today. It is kept because the
/// premise it defends -- that the link is never the subject -- does not
/// depend on which columns `classify_rpm_va_kind` happens to read.
fn is_authselect_pam_link(exec: &dyn Executor, path: &str, flags: &str) -> bool {
    if !path.starts_with(PAM_D_PREFIX) {
        return false;
    }
    if !flags.contains('L') || !flags.chars().all(|c| c == '.' || c == 'L') {
        return false;
    }
    match exec.resolve_final_target(Path::new(path)) {
        Ok(resolved) => resolved.to_string_lossy().starts_with(AUTHSELECT_PREFIX),
        Err(_) => false,
    }
}

/// Whether `path` is a PAM link `authselect select` writes again in the
/// image: `/etc/pam.d/<name>` resolving to `/etc/authselect/<name>`, a
/// file authselect generates ([`ghost::AUTHSELECT_GENERATED`], or
/// [`AUTHSELECT_SWITCHABLE_AUTH`]). A link to any other file under
/// `/etc/authselect/`, a custom profile's included, is not recreated, so
/// it is not one.
fn is_authselect_generated_pam_link(exec: &dyn Executor, path: &str) -> bool {
    let Some(name) = path.strip_prefix(PAM_D_PREFIX) else {
        return false;
    };
    let generated = format!("{AUTHSELECT_PREFIX}{name}");
    (generated == AUTHSELECT_SWITCHABLE_AUTH
        || ghost::AUTHSELECT_GENERATED
            .iter()
            .any(|(file, _)| *file == generated))
        && exec
            .resolve_final_target(Path::new(path))
            .is_ok_and(|resolved| resolved == Path::new(&generated))
}

/// Where an admin points a package symlink to mask the file it names.
const DEV_NULL: &str = "/dev/null";

/// § 5.1's RPM-owned mask rule: an `rpm -Va` entry with the readLink flag
/// `L` whose path resolves, through any number of hops, to `/dev/null` is
/// an RPM-owned config an admin masked, so it is `RpmOwnedModified`.
///
/// RPM verifies a file that is not a regular file through `L` alone: it
/// skips the size and digest checks for it (`lib/verify.c`,
/// `rpmVerifyFile`). `classify_rpm_va_kind` reads only those two columns,
/// so without this rule the row is `RpmOwnedDefault` and dropped, and
/// because its path is in `rpm_va_paths` the unowned walk skips it too.
/// The mask is then lost. Its content is read as for any entry, which for
/// `/dev/null` is empty, so the image gets an empty file of the same name.
///
/// A link re-pointed to any other file is not carried; it gets a scan
/// warning instead ([`repointed_package_link_warning`]).
fn is_rpm_owned_dev_null_link(exec: &dyn Executor, path: &str, flags: &str) -> bool {
    flags.contains('L')
        && exec
            .resolve_final_target(Path::new(path))
            .is_ok_and(|resolved| resolved == Path::new(DEV_NULL))
}

/// Why the collector could not capture a config file's content.
#[derive(Debug)]
pub(super) enum CaptureFailure {
    /// Over [`MAX_CONFIG_FILE_SIZE`].
    TooLarge {
        bytes: usize,
    },
    PermissionDenied,
    /// Any other read error, including content that is not UTF-8 text.
    Unreadable(std::io::Error),
    /// The machine-state read gate refused the file: a withheld member by
    /// path, alias or inode, or a keytab or whole-file private key by its
    /// content. The collector records a withheld row, never an advisory.
    Refused(inspectah_core::types::machine_state::MachineStateMember),
}

impl CaptureFailure {
    /// The rationale the `ContentNotCaptured` advisory for the file at
    /// `path` carries to the audit report, the HTML report and refine.
    pub(super) fn rationale(&self, path: &str) -> String {
        let cause = match self {
            Self::TooLarge { bytes } => {
                format!("file too large ({bytes} bytes, limit {MAX_CONFIG_FILE_SIZE})")
            }
            Self::PermissionDenied => "permission denied reading the file".to_string(),
            Self::Unreadable(e) => format!("file could not be read as text ({e})"),
            Self::Refused(member) => format!("machine-state file ({})", member.as_str()),
        };
        let advice = match CredentialStore::holding(path) {
            Some((store, _)) => format!(
                "Do not add this credential to the image: {}.",
                store.supply()
            ),
            None => "Add the file to the image by hand if it is needed.".to_string(),
        };
        format!("Content not captured: {cause}. {advice}")
    }
}

/// Reads file content with size guard.
///
/// Oversized and permission-denied files are also recorded in
/// `degraded_reasons`; other read errors are not, matching what the
/// inspector reported before failures became advisories.
pub(super) fn read_config_content(
    exec: &dyn Executor,
    path: &str,
    degraded_reasons: &mut Vec<String>,
) -> Result<String, CaptureFailure> {
    match exec.read_file(Path::new(path)) {
        Ok(content) if content.len() > MAX_CONFIG_FILE_SIZE => {
            degraded_reasons.push(format!("file too large ({} bytes): {path}", content.len()));
            Err(CaptureFailure::TooLarge {
                bytes: content.len(),
            })
        }
        Ok(content) => Ok(content),
        Err(e) if let Some(member) = inspectah_core::machine_state::refusal(&e) => {
            Err(CaptureFailure::Refused(member))
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            degraded_reasons.push(format!("permission denied reading {path}"));
            Err(CaptureFailure::PermissionDenied)
        }
        Err(e) => Err(CaptureFailure::Unreadable(e)),
    }
}

/// The disposition a collected entry takes when a modernization pattern
/// matches its path.
///
/// A `ContentNotCaptured` entry keeps that type, with the modernization
/// advice appended to its rationale, so the reports carry both reasons.
/// The type is what tells every later stage that the entry has no content:
/// the fleet merge keeps it out of the content variants on that basis.
/// Any other disposition is replaced by the modernization advisory.
fn with_modernization(entry: &ConfigFileEntry, modernization: Disposition) -> Disposition {
    let existing = &entry.disposition;
    match (existing, &modernization) {
        // The class decides a member; modernization never replaces it.
        _ if entry.is_machine_state() => existing.clone(),
        (
            Disposition::Informational {
                advisory:
                    Some(ReportAdvisory {
                        advisory_type: AdvisoryType::ContentNotCaptured,
                        rationale: failure,
                    }),
            },
            Disposition::Informational {
                advisory:
                    Some(ReportAdvisory {
                        rationale: advice, ..
                    }),
            },
        ) => Disposition::Informational {
            advisory: Some(ReportAdvisory::new(
                AdvisoryType::ContentNotCaptured,
                format!("{failure} Modernization: {advice}"),
            )),
        },
        _ => modernization,
    }
}

/// Checks if the source system is an ostree/bootc variant.
fn is_ostree_system(source: &SourceSystem) -> bool {
    matches!(
        source,
        SourceSystem::RpmOstree { .. } | SourceSystem::Bootc { .. }
    )
}

/// The file naming the system crypto policy.
const CRYPTO_POLICY_CONFIG: &str = "/etc/crypto-policies/config";

/// The scan warning when the crypto policy file's first line is not a
/// policy name; the path comes first. It never quotes the line: the file
/// is read before any config is collected.
const CRYPTO_POLICY_UNEXPECTED: &str = "does not start with a policy name (capital letters, \
     digits, `_`, `:`, `.` and `-`), so the Containerfile update-crypto-policies command will be \
     skipped";

/// The scan warning when the crypto policy is not `DEFAULT`; the path
/// comes first. It never names the policy: a value that passes the name
/// check can still be a secret (`PASSWORD:<value>` does), and redaction
/// does not scan warnings. The collected file carries the name.
const CRYPTO_POLICY_NOT_DEFAULT: &str = "names a crypto policy other than DEFAULT, which the base \
     image may use";

/// Detects the system crypto policy and adds a warning if non-default.
///
/// The file is opened only as a capture would open it
/// ([`admit::may_read_to_decide`]). Every warning here is fixed text and
/// the path, never a value read from the file.
fn detect_crypto_policy(exec: &dyn Executor, warnings: &mut Vec<Warning>) {
    if !admit::may_read_to_decide(exec, CRYPTO_POLICY_CONFIG) {
        return;
    }
    let content = match exec.read_file(Path::new(CRYPTO_POLICY_CONFIG)) {
        Ok(c) => c,
        Err(_) => return,
    };

    let first_line = content.lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        return;
    }

    // Strip inline comments
    let policy = if let Some(idx) = first_line.find('#') {
        first_line[..idx].trim()
    } else {
        first_line
    };

    if policy.is_empty() {
        return;
    }

    // Validate policy name format: uppercase letters, digits, underscores, colons, dots, hyphens
    let valid = policy.chars().all(|c| {
        c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | ':' | '.' | '-')
    });
    if !valid || !policy.starts_with(|c: char| c.is_ascii_uppercase()) {
        warnings.push(Warning {
            inspector: "config".into(),
            message: format!("{CRYPTO_POLICY_CONFIG} {CRYPTO_POLICY_UNEXPECTED}"),
            ..Default::default()
        });
        return;
    }

    if policy != "DEFAULT" {
        warnings.push(Warning {
            inspector: "config".into(),
            message: format!("{CRYPTO_POLICY_CONFIG} {CRYPTO_POLICY_NOT_DEFAULT}"),
            ..Default::default()
        });
    }
}

/// Whether the unowned walk refuses the file at `located` whatever put it
/// there, so the orphan pass refuses it too: the exclusion lists, unit
/// links and masks ([`is_never_carried_unowned`]), dev artifacts and
/// DHCP connections, on both spellings, and a PAM link `authselect
/// select` writes again, such as RHEL 10's unowned
/// `pam.d/switchable-auth`, which copied as a file would carry its
/// target's content and replace the image's link. One predicate for both
/// passes, so a path the walk keeps out cannot come back as an orphan.
fn is_refused_unowned(
    exec: &dyn Executor,
    located: &admit::Located,
    dhcp_paths: &HashSet<String>,
) -> bool {
    located
        .spellings()
        .any(|p| is_never_carried_unowned(exec, p) || is_dev_artifact(p) || dhcp_paths.contains(p))
        || is_authselect_generated_pam_link(exec, &located.path)
}

/// Detects orphaned config files from removed packages.
///
/// Reads dnf's history of removed packages ([`dnf_history`]), then walks
/// /etc for the files one of them left over
/// ([`dnf_history::RemovalHistory::package_for`]): a `.rpmsave` rpm
/// reported keeping for it, or a file named after it. A package
/// installed on the host now, in any version or architecture, has left
/// nothing over. A history read that stopped early is a scan warning in
/// `warnings`, and the pass runs on what was read.
/// The walk above records every unowned path it does not refuse, so
/// this pass adds only paths it refused, and refuses them as it does
/// ([`is_refused_unowned`]) except rpm's backup copies.
fn detect_orphaned_configs(
    exec: &dyn Executor,
    rpm_state: &RpmState,
    rpm_va_paths: &HashSet<String>,
    dhcp_paths: &HashSet<String>,
    collector: &mut ConfigCollector<'_>,
    warnings: &mut Vec<Warning>,
) {
    // Removed packages from dnf history, which reads only the history
    // database and so needs no network. Empty when dnf history is not
    // available: not fatal, the pass is skipped.
    let history = dnf_history::read_removal_history(exec);
    warnings.extend(history.incomplete.map(|w| w.into_warning()));
    let installed = &rpm_state.host_package_names;
    if history.removed().all(|name| installed.contains(name)) {
        return;
    }

    let etc_files = match walk_etc_recursive(exec, "/etc") {
        Ok(files) => files,
        Err(_) => return,
    };

    for rel_path in &etc_files {
        let abs_path = format!("/etc/{rel_path}");
        let Some(pkg_name) = history.package_for(&abs_path, installed) else {
            continue;
        };
        if collector.contains(&abs_path) {
            continue;
        }
        let Ok(located) = admit::locate(exec, &abs_path) else {
            continue;
        };
        // Ownership by the walked spelling only, as the walk above.
        // The walk's exclusions apply here, a held user unit link's
        // included, so it keeps its placeholder. rpm's backup copies
        // are not refused: a `.rpmsave` is the edited config rpm kept
        // when it removed the package, the leftover this pass is for.
        if rpm_state.is_rpm_owned(Path::new(&located.path))
            || rpm_va_paths.contains(&located.path)
            || is_refused_unowned(exec, &located, dhcp_paths)
        {
            continue;
        }
        if is_rpm_owned_via_symlink(exec, rpm_state, &abs_path) {
            continue;
        }

        let _ = collector.admit(Candidate {
            package: Some(pkg_name),
            ..Candidate::new(&abs_path, ConfigFileKind::Orphaned)
        });
    }
}

/// Ostree/bootc config detection.
///
/// Diffs /usr/etc against /etc overlays to find modified and unowned configs.
fn run_ostree_config(exec: &dyn Executor, collector: &mut ConfigCollector<'_>) {
    let etc = "/etc";
    let usr_etc = "/usr/etc";

    // Check if /etc exists (try read_dir since it's a directory)
    if exec.read_dir(Path::new(etc)).is_err() && !exec.file_exists(Path::new(etc)) {
        return;
    }

    // Ostree volatile names — system-generated, skip
    let volatile_names: HashSet<&str> = [
        "resolv.conf",
        "hostname",
        "machine-id",
        ".updated",
        "ld.so.cache",
    ]
    .into_iter()
    .collect();

    let skip_basenames: HashSet<&str> = ["os-release"].into_iter().collect();

    // Track /etc paths covered by Tier 1 (have a /usr/etc counterpart)
    let mut tier1_paths: HashSet<String> = HashSet::new();

    // Tier 1: /usr/etc -> /etc diff. Both reads go through the gate; a
    // refused /etc file is admitted so the collector records its row.
    if (exec.read_dir(Path::new(usr_etc)).is_ok() || exec.file_exists(Path::new(usr_etc)))
        && let Ok(files) = walk_etc_recursive(exec, usr_etc)
    {
        for rel_path in files {
            let basename = rel_path.rsplit('/').next().unwrap_or(&rel_path);
            if volatile_names.contains(basename) {
                continue;
            }

            let etc_path = format!("{etc}/{rel_path}");
            tier1_paths.insert(etc_path.clone());

            if !exec.file_exists(Path::new(&etc_path)) {
                continue; // Only in /usr/etc — normal ostree behavior
            }

            let candidate = Candidate::new(&etc_path, ConfigFileKind::RpmOwnedModified);

            let usr_content = match exec.read_file(Path::new(&format!("{usr_etc}/{rel_path}"))) {
                Ok(c) => c,
                Err(_) => continue,
            };
            match exec.read_file(Path::new(&etc_path)) {
                Ok(etc_content) if etc_content == usr_content => {}
                Ok(_) => {
                    let _ = collector.admit(candidate);
                }
                Err(e) if inspectah_core::machine_state::refusal(&e).is_some() => {
                    let _ = collector.admit(candidate);
                }
                Err(_) => {}
            }
        }
    }

    // Tier 2: /etc-only files (no /usr/etc counterpart)
    if let Ok(files) = walk_etc_recursive(exec, etc) {
        for rel_path in files {
            let abs_path = format!("{etc}/{rel_path}");
            if tier1_paths.contains(&abs_path) {
                continue;
            }

            let basename = rel_path.rsplit('/').next().unwrap_or(&rel_path);
            if volatile_names.contains(basename) || skip_basenames.contains(basename) {
                continue;
            }

            let _ = collector.admit(Candidate::new(&abs_path, ConfigFileKind::Unowned));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::defaults::reasons::DefaultReason;
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::traits::progress::NullProgress;
    use inspectah_core::types::config::ConfigCategory;
    use inspectah_core::types::machine_state::MachineStateMember;
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmVaEntry};
    use inspectah_core::types::system::SourceSystem;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn test_os_release() -> OsRelease {
        OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        }
    }

    fn test_source_system() -> SourceSystem {
        SourceSystem::PackageBased {
            os_release: test_os_release(),
        }
    }

    fn empty_rpm_state() -> RpmState {
        RpmState::default()
    }

    fn rpm_state_with_va_and_owned(
        va_entries: Vec<RpmVaEntry>,
        owned: Vec<&str>,
        packages: Vec<PackageEntry>,
    ) -> RpmState {
        let mut owned_paths = HashSet::new();
        for p in &owned {
            owned_paths.insert(PathBuf::from(p));
        }

        let mut path_to_package = HashMap::new();
        for (idx, pkg) in packages.iter().enumerate() {
            // Simple mapping: use package name to find owned paths
            for op in &owned {
                if op.contains(&pkg.name) {
                    path_to_package.insert(PathBuf::from(op), idx);
                }
            }
        }

        RpmState {
            owned_paths,
            packages,
            verification_results: Some(va_entries),
            path_to_package,
            ..Default::default()
        }
    }

    /// The mock command key of the ghost-file query.
    fn ghost_query_key() -> String {
        format!("rpm -qa --queryformat {}", ghost::RPM_FILE_FLAGS_FORMAT)
    }

    /// `mock` answering the ghost-file query with `stdout`, lines as rpm
    /// prints them for [`ghost::RPM_FILE_FLAGS_FORMAT`].
    fn with_ghost_query(mock: MockExecutor, stdout: &str) -> MockExecutor {
        mock.with_command(
            &ghost_query_key(),
            ExecResult {
                stdout: stdout.into(),
                exit_code: 0,
                ..Default::default()
            },
        )
    }

    fn base_mock_with_etc() -> MockExecutor {
        with_ghost_query(MockExecutor::new(), "")
            .with_dir("/etc", vec![])
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1, // no dnf history available
                    ..Default::default()
                },
            )
    }

    // ---- Test 15: test_config_rpm_owned_modified ----

    #[test]
    fn test_config_rpm_owned_modified() {
        let exec = with_ghost_query(MockExecutor::new(), "")
            .with_dir("/etc", vec!["httpd"])
            .with_dir("/etc/httpd", vec!["conf"])
            .with_dir("/etc/httpd/conf", vec!["httpd.conf"])
            .with_file(
                "/etc/httpd/conf/httpd.conf",
                "ServerRoot \"/etc/httpd\"\nListen 8080\n",
            )
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = rpm_state_with_va_and_owned(
            vec![RpmVaEntry {
                path: "/etc/httpd/conf/httpd.conf".into(),
                flags: "S.5....T.".into(),
                package: Some("httpd".into()),
            }],
            vec!["/etc/httpd/conf/httpd.conf"],
            vec![PackageEntry {
                name: "httpd".into(),
                version: "2.4.57".into(),
                state: PackageState::Added,
                ..Default::default()
            }],
        );

        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            assert_eq!(section.files.len(), 1);
            assert_eq!(section.files[0].kind, ConfigFileKind::RpmOwnedModified);
            assert_eq!(section.files[0].rpm_va_flags, Some("S.5....T.".to_string()));
            assert_eq!(section.files[0].package, Some("httpd".to_string()));
            assert!(section.files[0].content.contains("Listen 8080"));
        } else {
            panic!("expected Config section");
        }
    }

    // ---- Test 16: test_config_unowned ----

    #[test]
    fn test_config_unowned() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["custom-app.conf"])
            .with_file("/etc/custom-app.conf", "setting=value\n")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        // RPM state has no owned paths and no va entries
        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            assert_eq!(section.files.len(), 1);
            assert_eq!(section.files[0].kind, ConfigFileKind::Unowned);
            assert_eq!(section.files[0].path, "/etc/custom-app.conf");
        } else {
            panic!("expected Config section");
        }
    }

    /// Registration state that insights-client and subscription-manager
    /// write under `/etc` is host identity, not configuration, and must not
    /// reach the image: every machine deployed from it would carry the
    /// source host's Insights machine-id and `.registered` marker.
    ///
    /// The excluded paths are the unowned files a real RHEL 10.2 scan
    /// staged, plus `.unregistered`, the client's other registration
    /// marker. The same directories hold configuration the admin writes:
    /// Insights tags and redaction rules, and custom facts. Those must be
    /// carried, or the snapshot loses them with no record refine could
    /// recover. The sibling paths share a leading string with an excluded
    /// directory but not the directory itself, so they pin that the
    /// exclusion holds on a path boundary.
    ///
    /// The owned, modified files pin that the exclusions stay out of the
    /// rpm -Va branch: a package's own file, edited by the admin, is
    /// collected even in a directory the exclusions reach. The owned
    /// dotfile is one the dotfile rule matches, so the case fails if that
    /// rule is ever applied to rpm -Va results.
    #[test]
    fn test_config_unowned_skips_registration_state() {
        // (path, carried as an unowned config file)
        let cases: &[(&str, bool)] = &[
            ("/etc/insights-client/machine-id", false),
            ("/etc/insights-client/.registered", false),
            ("/etc/insights-client/.unregistered", false),
            ("/etc/insights-client/.lastupload", false),
            ("/etc/insights-client/.last-upload.results", false),
            ("/etc/rhsm/facts/insights-client.facts", false),
            ("/etc/pki/product/419.pem", false),
            ("/etc/insights-client/tags.yaml", true),
            ("/etc/insights-client/file-redaction.yaml", true),
            ("/etc/insights-client/file-content-redaction.yaml", true),
            ("/etc/rhsm/facts/site.facts", true),
            ("/etc/insights-client-local/machine-id", true),
            ("/etc/rhsm/facts-custom/site.facts", true),
            ("/etc/pki/product-default/README", true),
            ("/etc/pki/products/419.pem", true),
        ];
        // (path, content) of package-owned files the admin modified
        let owned_cases: &[(&str, &str)] = &[
            (
                "/etc/insights-client/insights-client.conf",
                "[insights-client]\nhttp_timeout=120\n",
            ),
            ("/etc/insights-client/.exp.sed", "s/secret/REDACTED/\n"),
        ];
        const CONTENT_CHANGED: &str = "S.5....T.";

        let mut exec = base_mock_with_etc();
        let all_paths = cases
            .iter()
            .map(|(path, _)| (*path, "host state\n"))
            .chain(owned_cases.iter().copied());
        for (path, content) in all_paths {
            let mut parent = String::from("/etc");
            let rel = path.strip_prefix("/etc/").expect("case path is under /etc");
            for component in rel.split('/') {
                exec = exec.with_dir_entry(&parent, component);
                parent = format!("{parent}/{component}");
            }
            exec = exec.with_file(path, content);
        }

        let rpm_state = rpm_state_with_va_and_owned(
            owned_cases
                .iter()
                .map(|(path, _)| RpmVaEntry {
                    path: (*path).into(),
                    flags: CONTENT_CHANGED.into(),
                    package: Some("insights-client".into()),
                })
                .collect(),
            owned_cases.iter().map(|(path, _)| *path).collect(),
            vec![PackageEntry {
                name: "insights-client".into(),
                version: "3.2.8".into(),
                state: PackageState::Added,
                ..Default::default()
            }],
        );
        let source = test_source_system();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let output = ConfigInspector::new()
            .inspect(&ctx, &NullProgress)
            .expect("should succeed");
        let SectionData::Config(ref section) = output.section else {
            panic!("expected Config section");
        };
        let carried: HashSet<&str> = section
            .files
            .iter()
            .filter(|f| f.kind == ConfigFileKind::Unowned)
            .map(|f| f.path.as_str())
            .collect();
        let collected: HashSet<&str> = section.files.iter().map(|f| f.path.as_str()).collect();

        for (path, expected) in cases {
            assert_eq!(
                carried.contains(path),
                *expected,
                "{path}: expected carried={expected}, unowned files were {carried:?}"
            );
            if !*expected {
                assert!(
                    !collected.contains(path),
                    "{path}: excluded registration file reached the section, files were {collected:?}"
                );
            }
        }

        // The registration state is a machine-state class member: a
        // visible withheld row, never carried. `/etc/pki/product/` stays
        // a silent exclusion.
        let withheld: HashSet<&str> = section.withheld.iter().map(|w| w.path.as_str()).collect();
        for (path, expected) in cases {
            let class = !*expected && !path.starts_with("/etc/pki/product/");
            assert_eq!(
                withheld.contains(path),
                class,
                "{path}: withheld rows {withheld:?}"
            );
        }

        // The class covers every branch: the package-owned dotfile the
        // Insights state rule matches is withheld on the rpm -Va branch
        // too, and its content is not held.
        let exp_sed = "/etc/insights-client/.exp.sed";
        assert!(withheld.contains(exp_sed));
        assert!(!collected.contains(exp_sed));
        for (path, content) in owned_cases.iter().filter(|(p, _)| *p != exp_sed) {
            let owned = section
                .files
                .iter()
                .find(|f| f.path == *path)
                .unwrap_or_else(|| panic!("{path} not collected, files were {collected:?}"));
            assert_eq!(owned.kind, ConfigFileKind::RpmOwnedModified, "{path}");
            assert_eq!(
                owned.rpm_va_flags.as_deref(),
                Some(CONTENT_CHANGED),
                "{path}"
            );
            assert_eq!(owned.package.as_deref(), Some("insights-client"), "{path}");
            assert_eq!(owned.content, *content, "{path}");
        }
    }

    /// Collect case 12: a modernization pattern never replaces the class's
    /// disposition.
    #[test]
    fn modernization_does_not_replace_the_class() {
        let advice = || Disposition::Informational {
            advisory: Some(ReportAdvisory::new(
                AdvisoryType::Modernization,
                "use x instead",
            )),
        };
        // As the scan records it, before the defaults: the class is the
        // path's. After them, the disposition names it too.
        let collected = ConfigFileEntry {
            path: "/etc/hostname".into(),
            ..Default::default()
        };
        assert_eq!(
            with_modernization(&collected, advice()),
            collected.disposition
        );
        let decided = ConfigFileEntry {
            disposition: Disposition::decided(
                false,
                Some(DefaultReason::MachineState {
                    member: inspectah_core::types::machine_state::CarriableMember::Hostname,
                }),
            ),
            ..collected
        };
        assert_eq!(with_modernization(&decided, advice()), decided.disposition);
    }

    // ---- Test 17: test_config_orphaned ----

    #[test]
    fn test_config_orphaned() {
        // Orphan detection: a file whose basename contains a removed package name
        // but is NOT already captured as unowned (because the unowned walk
        // already found it). To test orphan detection specifically, we need a
        // file that the unowned walk skips (e.g., it's rpm-owned) but the package
        // was removed — leaving the file behind.
        //
        // Simpler approach: verify the orphan detection logic runs by having a
        // file that the unowned walk finds AND verifying dnf history parsing works.
        // A file found in step 2 as Unowned is the normal behavior; orphan
        // detection (step 3) only catches files missed by step 2.
        let exec = with_ghost_query(MockExecutor::new(), "")
            .with_dir("/etc", vec!["oldpkg.conf", "active.conf"])
            .with_file("/etc/oldpkg.conf", "leftover config\n")
            .with_file("/etc/active.conf", "active config\n");
        let exec = dnf_history::with_removal_history(exec, &["oldpkg"]);

        // Mark active.conf as RPM-owned so only oldpkg.conf shows as unowned
        let rpm_state = rpm_state_with_va_and_owned(
            vec![],
            vec!["/etc/active.conf"],
            vec![PackageEntry {
                name: "active".into(),
                version: "1.0".into(),
                state: PackageState::Added,
                ..Default::default()
            }],
        );

        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            // oldpkg.conf should appear — either as Unowned (step 2 catches it
            // because it's not RPM-owned) or as Orphaned (step 3 would catch it
            // if step 2 didn't). In practice, step 2 finds it first as Unowned.
            // The orphaned path only catches files that step 2 missed.
            assert!(!section.files.is_empty(), "should find config files");
            let oldpkg = section
                .files
                .iter()
                .find(|f| f.path.contains("oldpkg"))
                .expect("should find oldpkg.conf");
            // Found as Unowned since step 2 picks it up first
            assert_eq!(oldpkg.kind, ConfigFileKind::Unowned);

            // active.conf is RPM-owned and not modified — should NOT appear
            assert!(
                !section.files.iter().any(|f| f.path.contains("active")),
                "RPM-owned unmodified file should not appear"
            );
        } else {
            panic!("expected Config section");
        }
    }

    /// Where the subscription-manager plugin is installed, `dnf history list` runs with the
    /// subscription-manager plugin disabled: it reads only the history
    /// database, so with the network blocked it waits on nothing.
    #[test]
    fn plugin_host_history_query_disables_the_subscription_plugin() {
        let exec = with_ghost_query(MockExecutor::new(), "")
            .with_dir("/etc", vec![])
            .with_subscription_plugin_offline();
        let exec = crate::inspectors::rpm::dnf_metadata::with_plugin_module(exec, "python3.9")
            .with_file(
                "/etc/dnf/plugins/subscription-manager.conf",
                "[main]\nenabled=1\n",
            )
            .with_command(
                "dnf --version",
                ExecResult {
                    stdout: "4.14.0\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            );
        let rpm_state = rpm_state_with_va_and_owned(vec![], vec![], vec![]);
        let source = test_source_system();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let _ = ConfigInspector::new().inspect(&ctx, &NullProgress);
        assert!(
            exec.command_log()
                .iter()
                .any(|l| l == "dnf --disableplugin=subscription-manager history list --reverse"),
            "{:?}",
            exec.command_log()
        );
        assert_eq!(exec.simulated_time(), std::time::Duration::ZERO);
    }

    // ---- Test 18: test_config_ostree_branch ----

    #[test]
    fn test_config_ostree_branch() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["custom.conf", "base.conf"])
            .with_file("/etc/custom.conf", "custom content\n")
            .with_dir("/usr/etc", vec!["base.conf"])
            .with_file("/usr/etc/base.conf", "base content\n")
            .with_file("/etc/base.conf", "modified content\n")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        // Use Bootc source system to trigger ostree branch
        let source = SourceSystem::Bootc {
            os_release: test_os_release(),
            booted_image: "quay.io/test:latest".into(),
            staged_image: None,
        };

        let rpm_state = empty_rpm_state();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            // Should find modified base.conf (different content in /etc vs /usr/etc)
            let modified: Vec<_> = section
                .files
                .iter()
                .filter(|f| f.kind == ConfigFileKind::RpmOwnedModified)
                .collect();
            assert!(!modified.is_empty(), "should detect modified ostree config");
            // Should find unowned custom.conf (only in /etc, not in /usr/etc)
            let unowned: Vec<_> = section
                .files
                .iter()
                .filter(|f| f.kind == ConfigFileKind::Unowned)
                .collect();
            assert!(!unowned.is_empty(), "should detect unowned ostree config");
            // Recorded under the absolute spelling every other branch uses,
            // so refine, the export and the fleet merge key see one path.
            let paths: Vec<&str> = section.files.iter().map(|f| f.path.as_str()).collect();
            assert_eq!(paths, ["/etc/base.conf", "/etc/custom.conf"]);
        } else {
            panic!("expected Config section");
        }
    }

    /// An `/etc`-only file on the ostree branch that cannot be read is
    /// recorded like any other branch's: a `ContentNotCaptured` advisory
    /// and a degraded reason, never an ordinary row with empty content.
    #[test]
    fn test_config_ostree_unreadable_etc_only_file_is_not_captured() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["custom.conf", "secret.conf"])
            .with_file("/etc/custom.conf", "custom content\n")
            .with_file_error("/etc/secret.conf", std::io::ErrorKind::PermissionDenied)
            .with_dir("/usr/etc", vec![])
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );
        let source = SourceSystem::Bootc {
            os_release: test_os_release(),
            booted_image: "quay.io/test:latest".into(),
            staged_image: None,
        };
        let rpm_state = empty_rpm_state();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let Err(InspectorError::Degraded { reason, partial }) =
            ConfigInspector::new().inspect(&ctx, &NullProgress)
        else {
            panic!("an unreadable /etc-only file degrades the section");
        };
        assert!(
            reason.contains("permission denied reading /etc/secret.conf"),
            "{reason}"
        );
        let SectionData::Config(section) = partial.section else {
            panic!("expected Config section");
        };
        let secret = section
            .files
            .iter()
            .find(|f| f.path == "/etc/secret.conf")
            .expect("the unreadable file keeps its row");
        assert!(secret.content.is_empty());
        assert!(
            matches!(
                &secret.disposition,
                Disposition::Informational { advisory: Some(a) }
                    if a.advisory_type == AdvisoryType::ContentNotCaptured
            ),
            "{:?}",
            secret.disposition
        );
    }

    // ---- Test 19: test_config_crypto_policy_detection ----

    #[test]
    fn test_config_crypto_policy_detection() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec![])
            .with_file("/etc/crypto-policies/config", "FUTURE\n")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        let warning = output
            .warnings
            .iter()
            .find(|w| w.message.starts_with(CRYPTO_POLICY_CONFIG))
            .expect("should warn about non-DEFAULT crypto policy");
        assert!(
            !warning.message.contains("FUTURE"),
            "the warning never quotes the file: {}",
            warning.message
        );
    }

    // ---- Test 20: test_config_degraded_permission_denied ----

    #[test]
    fn test_config_degraded_permission_denied() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["readable", "secret"])
            .with_dir("/etc/readable", vec!["file.conf"])
            .with_file("/etc/readable/file.conf", "content\n")
            .with_file_error(
                "/etc/secret/shadow.conf",
                std::io::ErrorKind::PermissionDenied,
            )
            .with_dir("/etc/secret", vec!["shadow.conf"])
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        match result {
            Err(InspectorError::Degraded { reason, partial }) => {
                assert!(
                    reason.contains("permission denied"),
                    "expected permission denied in reason, got: {reason}"
                );
                if let SectionData::Config(ref section) = partial.section {
                    // Should still have partial results
                    assert!(
                        !section.files.is_empty(),
                        "degraded should still have partial files"
                    );
                } else {
                    panic!("expected Config section in degraded output");
                }
            }
            other => panic!("expected Degraded error for permission denied, got: {other:?}"),
        }
    }

    // ---- Test 21: test_config_empty_etc ----

    #[test]
    fn test_config_empty_etc() {
        let exec = base_mock_with_etc();

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed on empty /etc");
        if let SectionData::Config(ref section) = output.section {
            assert!(section.files.is_empty());
        } else {
            panic!("expected Config section");
        }
    }

    // ---- Test 22: test_config_content_read ----

    #[test]
    fn test_config_content_read() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["app.conf"])
            .with_file(
                "/etc/app.conf",
                "# Application config\nport=8080\nhost=0.0.0.0\n",
            )
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            assert_eq!(section.files.len(), 1);
            assert!(section.files[0].content.contains("port=8080"));
        } else {
            panic!("expected Config section");
        }
    }

    // ---- Test 23: test_config_dhcp_excluded ----

    #[test]
    fn test_config_dhcp_excluded() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["NetworkManager"])
            .with_dir("/etc/NetworkManager", vec!["system-connections"])
            .with_dir(
                "/etc/NetworkManager/system-connections",
                vec!["eth0.nmconnection"],
            )
            .with_file(
                "/etc/NetworkManager/system-connections/eth0.nmconnection",
                "[connection]\nid=eth0\n[ipv4]\nmethod=auto\n",
            )
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            let has_dhcp = section.files.iter().any(|f| f.path.contains("eth0"));
            assert!(!has_dhcp, "DHCP connections should be excluded from config");
        } else {
            panic!("expected Config section");
        }
    }

    // ---- Test 24: test_config_category_assignment ----

    #[test]
    fn test_config_category_assignment() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["tmpfiles.d", "sysctl.d"])
            .with_dir("/etc/tmpfiles.d", vec!["custom.conf"])
            .with_file("/etc/tmpfiles.d/custom.conf", "d /tmp/custom 0755\n")
            .with_dir("/etc/sysctl.d", vec!["99-custom.conf"])
            .with_file("/etc/sysctl.d/99-custom.conf", "vm.swappiness=10\n")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            let tmpfiles_entry = section
                .files
                .iter()
                .find(|f| f.path.contains("tmpfiles.d"))
                .expect("should find tmpfiles entry");
            assert_eq!(tmpfiles_entry.category, ConfigCategory::Tmpfiles);

            let sysctl_entry = section
                .files
                .iter()
                .find(|f| f.path.contains("sysctl.d"))
                .expect("should find sysctl entry");
            assert_eq!(sysctl_entry.category, ConfigCategory::Sysctl);
        } else {
            panic!("expected Config section");
        }
    }

    // ---- Test 25: test_config_diff_against_rpm_always_none ----

    #[test]
    fn test_config_diff_against_rpm_always_none() {
        let exec = with_ghost_query(MockExecutor::new(), "")
            .with_dir("/etc", vec!["custom.conf"])
            .with_file("/etc/custom.conf", "content\n")
            .with_file("/etc/httpd/conf/httpd.conf", "modified\n")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = rpm_state_with_va_and_owned(
            vec![RpmVaEntry {
                path: "/etc/httpd/conf/httpd.conf".into(),
                flags: "S.5....T.".into(),
                package: Some("httpd".into()),
            }],
            vec!["/etc/httpd/conf/httpd.conf"],
            vec![PackageEntry {
                name: "httpd".into(),
                version: "2.4.57".into(),
                state: PackageState::Added,
                ..Default::default()
            }],
        );

        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            for file in &section.files {
                assert!(
                    file.diff_against_rpm.is_none(),
                    "diff_against_rpm should be None in Phase 2 for path: {}",
                    file.path
                );
            }
        } else {
            panic!("expected Config section");
        }
    }

    // ---- RPM state None -> Failed ----

    #[test]
    fn test_rpm_state_none_returns_failed() {
        let exec = MockExecutor::new();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: None,
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        match result {
            Err(InspectorError::Failed { reason }) => {
                assert!(
                    reason.contains("RPM prerequisite"),
                    "expected RPM prerequisite message, got: {reason}"
                );
            }
            other => panic!("expected Failed error for None rpm_state, got: {other:?}"),
        }
    }

    // -- classify_rpm_va_kind tests -------------------------------------------

    #[test]
    fn va_digest_change_is_modified() {
        // S.5....T. — size and digest changed (content modification)
        assert_eq!(
            classify_rpm_va_kind("S.5....T."),
            ConfigFileKind::RpmOwnedModified
        );
    }

    #[test]
    fn va_size_only_is_modified() {
        // S........  — only size changed
        assert_eq!(
            classify_rpm_va_kind("S........"),
            ConfigFileKind::RpmOwnedModified
        );
    }

    #[test]
    fn va_digest_only_is_modified() {
        // ..5......  — only digest changed
        assert_eq!(
            classify_rpm_va_kind("..5......"),
            ConfigFileKind::RpmOwnedModified
        );
    }

    #[test]
    fn va_mtime_only_is_default() {
        // .......T.  — only mtime changed (scriptlet-regenerated)
        assert_eq!(
            classify_rpm_va_kind(".......T."),
            ConfigFileKind::RpmOwnedDefault
        );
    }

    #[test]
    fn va_mode_and_mtime_is_default() {
        // .M.....T.  — mode + mtime (metadata-only change)
        assert_eq!(
            classify_rpm_va_kind(".M.....T."),
            ConfigFileKind::RpmOwnedDefault
        );
    }

    #[test]
    fn va_group_only_is_default() {
        // ......G..  — only group changed
        assert_eq!(
            classify_rpm_va_kind("......G.."),
            ConfigFileKind::RpmOwnedDefault
        );
    }

    #[test]
    fn va_all_dots_is_default() {
        // .........  — all dots (no changes detected but listed)
        assert_eq!(
            classify_rpm_va_kind("........."),
            ConfigFileKind::RpmOwnedDefault
        );
    }

    /// Tripwire for `is_authselect_pam_link`, which is unreachable while
    /// this holds.
    ///
    /// The authselect skip exists for an `rpm -Va` entry whose only flag
    /// is `L`. This classifier reads the size and digest columns only, so
    /// such an entry is already `RpmOwnedDefault` and already dropped
    /// before the skip can matter. Widening the classifier to read the
    /// readLink column is the one change that makes the skip live, and it
    /// fails this assertion at exactly that moment.
    #[test]
    fn va_link_only_is_default_which_is_why_the_authselect_skip_is_unreachable() {
        assert_eq!(
            classify_rpm_va_kind("....L...."),
            ConfigFileKind::RpmOwnedDefault
        );
    }

    #[test]
    fn test_config_inspector_emits_progress_events() {
        use inspectah_core::traits::progress::VecProgress;
        use inspectah_core::types::progress::{MetricKind, ProgressEvent, StepId};

        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["app.conf"])
            .with_file("/etc/app.conf", "setting=value\n")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let progress = VecProgress::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &progress);
        assert!(result.is_ok(), "inspect should succeed");

        let events = progress.events();

        // Verify the three step-started events appear in order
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
                &StepId::ApplyingRpmVerification,
                &StepId::WalkingFilesystem,
                &StepId::ClassifyingConfigs,
            ]
        );

        // Verify each step has a matching StepFinished
        let finished_ids: Vec<&StepId> = events
            .iter()
            .filter_map(|e| match e {
                ProgressEvent::StepFinished { step, .. } => Some(step),
                _ => None,
            })
            .collect();
        assert_eq!(
            finished_ids,
            &[
                &StepId::ApplyingRpmVerification,
                &StepId::WalkingFilesystem,
                &StepId::ClassifyingConfigs,
            ]
        );

        // Verify ConfigsModified metric is emitted
        let has_metric = events.iter().any(|e| {
            matches!(
                e,
                ProgressEvent::Metric {
                    kind: MetricKind::ConfigsModified,
                    ..
                }
            )
        });
        assert!(has_metric, "should emit ConfigsModified metric");
    }

    // ---- Symlink-aware ownership tests ----

    #[test]
    fn test_is_rpm_owned_via_symlink_resolves_to_owned_path() {
        // /etc/ssl/certs/ca-bundle.crt -> /etc/pki/tls/certs/ca-bundle.crt
        // RPM owns the target, not the symlink.
        let exec = MockExecutor::new().with_link(
            "/etc/ssl/certs/ca-bundle.crt",
            "/etc/pki/tls/certs/ca-bundle.crt",
        );

        let rpm_state = rpm_state_with_va_and_owned(
            vec![],
            vec!["/etc/pki/tls/certs/ca-bundle.crt"],
            vec![PackageEntry {
                name: "ca-certificates".into(),
                version: "2023.2.60".into(),
                state: PackageState::Added,
                ..Default::default()
            }],
        );

        assert!(
            is_rpm_owned_via_symlink(&exec, &rpm_state, "/etc/ssl/certs/ca-bundle.crt"),
            "symlink to RPM-owned path should be detected as owned"
        );
    }

    #[test]
    fn test_is_rpm_owned_via_symlink_not_a_symlink() {
        // Regular file, not a symlink — should return false
        let exec =
            MockExecutor::new().with_file("/etc/httpd/conf/httpd.conf", "ServerRoot /etc/httpd");

        let rpm_state = rpm_state_with_va_and_owned(
            vec![],
            vec!["/etc/httpd/conf/httpd.conf"],
            vec![PackageEntry {
                name: "httpd".into(),
                version: "2.4.57".into(),
                state: PackageState::Added,
                ..Default::default()
            }],
        );

        assert!(
            !is_rpm_owned_via_symlink(&exec, &rpm_state, "/etc/httpd/conf/httpd.conf"),
            "non-symlink should not trigger symlink ownership check"
        );
    }

    #[test]
    fn test_is_rpm_owned_via_symlink_resolves_to_unowned() {
        // Symlink to a path that is also not RPM-owned
        let exec = MockExecutor::new().with_link("/etc/custom/link.conf", "/etc/custom/real.conf");

        let rpm_state = empty_rpm_state();

        assert!(
            !is_rpm_owned_via_symlink(&exec, &rpm_state, "/etc/custom/link.conf"),
            "symlink to unowned path should return false"
        );
    }

    #[test]
    fn test_symlinked_dir_files_not_in_unowned_output() {
        // Integration test: /etc/httpd/modules is a directory symlink to
        // /usr/lib64/httpd/modules. Files under it should NOT appear as
        // unowned in the inspector output.
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["httpd"])
            .with_dir("/etc/httpd", vec!["conf", "modules"])
            .with_dir("/etc/httpd/conf", vec!["httpd.conf"])
            // modules dir is a symlink outside /etc
            .with_dir("/etc/httpd/modules", vec!["mod_ssl.so", "mod_proxy.so"])
            .with_link("/etc/httpd/modules", "/usr/lib64/httpd/modules")
            .with_file("/etc/httpd/conf/httpd.conf", "ServerRoot /etc/httpd")
            .with_file("/etc/httpd/modules/mod_ssl.so", "<binary>")
            .with_file("/etc/httpd/modules/mod_proxy.so", "<binary>")
            .with_command(
                "rpm -Va",
                ExecResult {
                    stdout: "S.5....T.  c /etc/httpd/conf/httpd.conf\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1, // dnf not available
                    ..Default::default()
                },
            );

        let rpm_state = rpm_state_with_va_and_owned(
            vec![RpmVaEntry {
                path: "/etc/httpd/conf/httpd.conf".into(),
                flags: "S.5....T.".into(),
                package: Some("httpd".into()),
            }],
            vec!["/etc/httpd/conf/httpd.conf"],
            vec![PackageEntry {
                name: "httpd".into(),
                version: "2.4.57".into(),
                state: PackageState::Added,
                ..Default::default()
            }],
        );

        let ctx = InspectionContext {
            source_system: &test_source_system(),
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let inspector = ConfigInspector::new();
        let progress = NullProgress;
        let result = inspector.inspect(&ctx, &progress);

        let section = match result {
            Ok(output) => match output.section {
                SectionData::Config(s) => s,
                _ => panic!("expected Config section"),
            },
            Err(InspectorError::Degraded { partial, .. }) => match partial.section {
                SectionData::Config(s) => s,
                _ => panic!("expected Config section"),
            },
            Err(e) => panic!("unexpected error: {e:?}"),
        };

        // httpd.conf should be captured as modified
        assert!(
            section.files.iter().any(|f| f.path.contains("httpd.conf")),
            "httpd.conf should be in output"
        );

        // .so files should NOT appear — the directory symlink is skipped
        assert!(
            !section.files.iter().any(|f| f.path.contains("mod_ssl")),
            "mod_ssl.so should not appear (directory symlink outside /etc)"
        );
        assert!(
            !section.files.iter().any(|f| f.path.contains("mod_proxy")),
            "mod_proxy.so should not appear (directory symlink outside /etc)"
        );
    }

    // ---- User unit enablement links ----

    /// The Configuration section the inspector collects from `exec`, with
    /// no package owning anything.
    fn inspect_user_units(exec: &MockExecutor) -> ConfigSection {
        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        let output = ConfigInspector::new()
            .inspect(&ctx, &NullProgress)
            .expect("should succeed");
        let SectionData::Config(section) = output.section else {
            panic!("expected Config section");
        };
        section
    }

    /// The `(link path, unit)` of every user unit enablement placeholder.
    fn user_unit_placeholders(section: &ConfigSection) -> Vec<(String, String)> {
        let mut placeholders: Vec<(String, String)> = section
            .files
            .iter()
            .filter_map(|f| {
                f.user_unit_enablement()
                    .map(|e| (f.path.clone(), e.unit.as_str().to_owned()))
            })
            .collect();
        placeholders.sort();
        placeholders
    }

    /// Only a link to the admin user unit file its unit loads from, when
    /// the section carries that file, becomes a `UserUnitEnablement`
    /// placeholder: a plain unit, an instance backed by its template and
    /// an instance with its own concrete file. A vendor link, a dangling
    /// link, a link to a FIFO and a link to a template while the
    /// instance's concrete file exists leave nothing, and the FIFO is
    /// never opened (`with_special_file` panics on a read).
    #[test]
    fn user_unit_links_become_placeholders_only_for_carried_admin_units() {
        const USER: &str = "/etc/systemd/user";
        const WANTS: &str = "/etc/systemd/user/default.target.wants";
        const REQUIRES: &str = "/etc/systemd/user/timers.target.requires";
        const UNIT: &str = "[Install]\nWantedBy=default.target\n";
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["systemd"])
            .with_dir("/etc/systemd", vec!["user"])
            .with_dir(
                USER,
                vec![
                    "sync.service",
                    "fifo.service",
                    "agent@.service",
                    "agent@home.service",
                    "tool@.service",
                    "tool@x.service",
                    "default.target.wants",
                    "timers.target.requires",
                ],
            )
            .with_file(&format!("{USER}/sync.service"), UNIT)
            .with_special_file(&format!("{USER}/fifo.service"))
            .with_file(&format!("{USER}/agent@.service"), UNIT)
            .with_file(&format!("{USER}/agent@home.service"), UNIT)
            .with_file(&format!("{USER}/tool@.service"), UNIT)
            .with_file(&format!("{USER}/tool@x.service"), UNIT)
            .with_dir(
                WANTS,
                vec![
                    "sync.service",
                    "pipewire.service",
                    "gone.service",
                    "fifo.service",
                    "agent@work.service",
                    "agent@home.service",
                    "tool@x.service",
                ],
            )
            .with_link(
                &format!("{WANTS}/sync.service"),
                &format!("{USER}/sync.service"),
            )
            .with_link(
                &format!("{WANTS}/pipewire.service"),
                "/usr/lib/systemd/user/pipewire.service",
            )
            .with_dangling_link(
                &format!("{WANTS}/gone.service"),
                &format!("{USER}/gone.service"),
            )
            .with_link(
                &format!("{WANTS}/fifo.service"),
                &format!("{USER}/fifo.service"),
            )
            .with_link(&format!("{WANTS}/agent@work.service"), "../agent@.service")
            .with_link(
                &format!("{WANTS}/agent@home.service"),
                "../agent@home.service",
            )
            .with_link(&format!("{WANTS}/tool@x.service"), "../tool@.service")
            .with_dir(REQUIRES, vec!["sync.service"])
            .with_link(&format!("{REQUIRES}/sync.service"), "../sync.service")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );
        let section = inspect_user_units(&exec);

        let expected: Vec<(String, String)> = [
            (
                "/etc/systemd/user/default.target.wants/agent@home.service",
                "agent@home.service",
            ),
            (
                "/etc/systemd/user/default.target.wants/agent@work.service",
                "agent@work.service",
            ),
            (
                "/etc/systemd/user/default.target.wants/sync.service",
                "sync.service",
            ),
            (
                "/etc/systemd/user/timers.target.requires/sync.service",
                "sync.service",
            ),
        ]
        .iter()
        .map(|(p, u)| ((*p).to_owned(), (*u).to_owned()))
        .collect();
        assert_eq!(user_unit_placeholders(&section), expected);
        for entry in section
            .files
            .iter()
            .filter(|f| f.user_unit_enablement().is_some())
        {
            assert!(
                entry.content.is_empty(),
                "{}: a link carries no content",
                entry.path
            );
            assert!(!entry.content_captured(), "{}", entry.path);
        }
        let unit = section
            .files
            .iter()
            .find(|f| f.path == "/etc/systemd/user/sync.service")
            .expect("the admin unit file is a config entry");
        assert!(unit.content_captured());
        for path in [
            "/etc/systemd/user/default.target.wants/pipewire.service",
            "/etc/systemd/user/default.target.wants/gone.service",
            "/etc/systemd/user/default.target.wants/fifo.service",
            "/etc/systemd/user/default.target.wants/tool@x.service",
            "/etc/systemd/user/fifo.service",
        ] {
            assert!(
                !section.files.iter().any(|f| f.path == path),
                "{path} must leave no entry"
            );
        }
    }

    /// Orphan detection leaves dependency directory links alone. A removed
    /// package named like a unit used to take the held user link, and a
    /// system link too, as an `Orphaned` entry carrying the unit file's
    /// bytes at the link's path; the user link must stay a placeholder and
    /// the system link, unit state the units inspector records, no entry.
    #[test]
    fn orphan_detection_skips_unit_dependency_links() {
        const USER: &str = "/etc/systemd/user";
        const SYSTEM: &str = "/etc/systemd/system";
        const UNIT: &str = "[Install]\nWantedBy=default.target\n";
        let user_link = format!("{USER}/default.target.wants/sync.service");
        let system_link = format!("{SYSTEM}/multi-user.target.wants/sync.service");
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["systemd"])
            .with_dir("/etc/systemd", vec!["user", "system"])
            .with_dir(USER, vec!["sync.service", "default.target.wants"])
            .with_file(&format!("{USER}/sync.service"), UNIT)
            .with_dir(
                &format!("{USER}/default.target.wants"),
                vec!["sync.service"],
            )
            .with_link(&user_link, "../sync.service")
            .with_dir(SYSTEM, vec!["sync.service", "multi-user.target.wants"])
            .with_file(&format!("{SYSTEM}/sync.service"), UNIT)
            .with_dir(
                &format!("{SYSTEM}/multi-user.target.wants"),
                vec!["sync.service"],
            )
            .with_link(&system_link, "../sync.service");
        let exec = dnf_history::with_removal_history(exec, &["sync"]);
        let section = inspect_user_units(&exec);

        assert_eq!(
            user_unit_placeholders(&section),
            [(user_link.clone(), "sync.service".to_owned())]
        );
        let user_entry = section
            .files
            .iter()
            .find(|f| f.path == user_link)
            .expect("the user link's placeholder");
        assert!(user_entry.content.is_empty(), "{user_entry:?}");
        assert!(
            !section.files.iter().any(|f| f.path == system_link),
            "the system link must leave no entry"
        );
        assert!(
            !section
                .files
                .iter()
                .any(|f| f.kind == ConfigFileKind::Orphaned && f.path.contains(".wants/")),
            "no dependency link is an orphan"
        );
    }

    /// The orphan pass refuses what the walk refuses. Each path below is
    /// named after a package `dnf history` reports removed and is one the
    /// walk keeps out, by each kind of exclusion; none may come back as an
    /// entry. A `.rpmsave` is still an orphan, and a held user unit link
    /// still a placeholder.
    #[test]
    fn orphan_detection_applies_the_walk_exclusions() {
        const UNIT: &str = "[Install]\nWantedBy=default.target\n";
        const USER_LINK: &str = "/etc/systemd/user/default.target.wants/sync.service";
        const RPMSAVE: &str = "/etc/sync.conf.rpmsave";
        enum Node {
            File(&'static str),
            Link(&'static str),
        }
        // (path, what is there, the exclusion that keeps it out)
        let refused: &[(&str, Node, &str)] = &[
            (
                "/etc/shadow-",
                Node::File("root:$6$salt$hash:19000:0:99999:7:::\n"),
                "exact, account database backup",
            ),
            (
                "/etc/sysconfig/kernel",
                Node::File("DEFAULTKERNEL=kernel-core\n"),
                "exact",
            ),
            (
                "/etc/lvm/backup/syncvg",
                Node::File("syncvg {\n}\n"),
                "glob",
            ),
            (
                "/etc/pki/product/sync.pem",
                Node::File("-----BEGIN CERTIFICATE-----\n"),
                "prefix, subscription identity",
            ),
            ("/etc/.tox", Node::File("[tox]\n"), "dev artifact"),
            (
                "/etc/systemd/system/sync.service",
                Node::Link("../user/sync.service"),
                "system unit symlink",
            ),
            (
                "/etc/systemd/system/multi-user.target.wants/sync.service",
                Node::Link("../sync.service"),
                "unit dependency link",
            ),
            (
                "/etc/NetworkManager/system-connections/sync.nmconnection",
                Node::File("[ipv4]\nmethod=auto\n"),
                "DHCP connection",
            ),
            (
                "/etc/pam.d/system-auth",
                Node::Link("/etc/authselect/system-auth"),
                "authselect PAM link",
            ),
        ];
        let kept: &[(&str, Node)] = &[
            ("/etc/systemd/user/sync.service", Node::File(UNIT)),
            (USER_LINK, Node::Link("../sync.service")),
            (RPMSAVE, Node::File("edited=yes\n")),
            ("/etc/authselect/system-auth", Node::File("auth required\n")),
        ];
        let mut exec = dnf_history::with_removal_history(
            MockExecutor::new(),
            &["sync", "shadow", "kernel", "tox", "auth"],
        );
        let nodes = refused
            .iter()
            .map(|(path, node, _)| (path, node))
            .chain(kept.iter().map(|(path, node)| (path, node)));
        for (path, node) in nodes {
            // List the path in each directory down from /etc.
            let mut child = *path;
            while let Some((parent, name)) = child.rsplit_once('/')
                && child != "/etc"
            {
                exec = exec.with_dir_entry(parent, name);
                child = parent;
            }
            exec = match node {
                Node::File(content) => exec.with_file(path, content),
                Node::Link(target) => exec.with_link(path, target),
            };
        }
        let section = inspect_user_units(&exec);

        let came_back: Vec<_> = refused
            .iter()
            .filter(|(path, _, _)| section.files.iter().any(|f| f.path == *path))
            .map(|(path, _, exclusion)| format!("{path} ({exclusion})"))
            .collect();
        assert!(came_back.is_empty(), "came back: {came_back:#?}");
        let orphan = section
            .files
            .iter()
            .find(|f| f.path == RPMSAVE)
            .expect("the .rpmsave is an orphan");
        assert_eq!(orphan.kind, ConfigFileKind::Orphaned);
        assert_eq!(orphan.content, "edited=yes\n");
        assert_eq!(
            user_unit_placeholders(&section),
            [(USER_LINK.to_owned(), "sync.service".to_owned())]
        );
    }

    /// rpm's copies stay orphans, but a copy of a file the collector
    /// protects is screened as that file on every route that reaches it:
    /// the orphan pass's backup exception, and a live link the walk reads
    /// through. A copy of a machine-state member is withheld as the
    /// member, a copy of an account database is no row at all, and none
    /// of them is opened.
    #[test]
    fn rpm_copies_of_protected_files_are_screened_as_their_file() {
        const ORDINARY: &str = "/etc/sync.conf.rpmsave";
        const SERVICE_KEY: &str = "/etc/chrony.keys.rpmsave";
        const MACHINE_ID: &str = "/etc/machine-id.rpmsave";
        const KEY_LINK: &str = "/etc/sync/peer.keys";
        const ACCOUNT_LINK: &str = "/etc/sync/users.db";
        const SHADOW_BACKUP_COPY: &str = "/etc/shadow-.rpmsave";
        const HASH: &str = "$6$c29tZXNhbHQ$copymarker";
        let accounts = [
            SHADOW_BACKUP_COPY,
            "/etc/shadow.rpmsave",
            "/etc/gshadow-.rpmnew",
        ];
        let mut exec = dnf_history::with_removal_history(
            MockExecutor::new(),
            &["sync", "chrony", "machine", "shadow"],
        );
        let files = [
            (ORDINARY, "edited=yes\n".to_owned()),
            (SERVICE_KEY, "1 SHA1 HEX:copymarker\n".to_owned()),
            (MACHINE_ID, "copymarker\n".to_owned()),
        ]
        .into_iter()
        .chain(accounts.map(|p| (p, format!("root:{HASH}:19000:0:99999:7:::\n"))));
        for (path, content) in files {
            let name = path.strip_prefix("/etc/").expect("under /etc");
            exec = exec.with_dir_entry("/etc", name).with_file(path, &content);
        }
        exec = exec
            .with_dir_entry("/etc", "sync")
            .with_dir_entry("/etc/sync", "peer.keys")
            .with_dir_entry("/etc/sync", "users.db")
            .with_link(KEY_LINK, SERVICE_KEY)
            .with_link(ACCOUNT_LINK, SHADOW_BACKUP_COPY);
        let section = inspect_user_units(&exec);

        let account_rows: Vec<&str> = section
            .files
            .iter()
            .map(|f| f.path.as_str())
            .chain(section.withheld.iter().map(|w| w.path.as_str()))
            .filter(|p| accounts.contains(p) || *p == ACCOUNT_LINK)
            .collect();
        assert!(account_rows.is_empty(), "account copies: {account_rows:?}");
        let withheld: Vec<(&str, MachineStateMember, &ConfigFileKind)> = section
            .withheld
            .iter()
            .map(|w| (w.path.as_str(), w.member, &w.kind))
            .collect();
        assert_eq!(
            withheld,
            [
                (
                    SERVICE_KEY,
                    MachineStateMember::ServiceKey,
                    &ConfigFileKind::Orphaned
                ),
                (
                    MACHINE_ID,
                    MachineStateMember::MachineId,
                    &ConfigFileKind::Orphaned
                ),
                (
                    KEY_LINK,
                    MachineStateMember::ServiceKey,
                    &ConfigFileKind::Unowned
                ),
            ]
        );
        for path in accounts.iter().chain(&[SERVICE_KEY, MACHINE_ID]) {
            assert!(!exec.was_read(path), "{path} was opened");
        }
        assert!(
            !section
                .files
                .iter()
                .any(|f| f.content.contains("copymarker")),
            "a protected copy's content was recorded"
        );
        let orphan = section
            .files
            .iter()
            .find(|f| f.path == ORDINARY)
            .expect("an ordinary .rpmsave is still an orphan");
        assert_eq!(orphan.kind, ConfigFileKind::Orphaned);
        assert_eq!(orphan.content, "edited=yes\n");
    }

    /// The config inspector's output for `exec` on a host whose installed
    /// packages are `installed`, every version and architecture by name.
    fn inspect_with_installed(exec: &MockExecutor, installed: &[&str]) -> InspectorOutput {
        let rpm_state = RpmState {
            host_package_names: installed.iter().map(|n| n.to_string()).collect(),
            ..Default::default()
        };
        let source = test_source_system();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        ConfigInspector::new()
            .inspect(&ctx, &NullProgress)
            .expect("should succeed")
    }

    /// Each leftover is listed under the removed package it belongs to,
    /// and only when that package is not installed now: rpm's `saved as`
    /// message names the package of a copy it kept, a file named after a
    /// removed package is that package's, the longest name winning, and
    /// a name inside another word names nothing.
    #[test]
    fn orphans_belong_to_the_package_rpm_or_their_name_names() {
        // Oldest first: `gone` installed, `chrony` and `foo` removed then
        // `chrony` installed again, `rsyslog` removed with
        // `rsyslog-logrotate`, `bind` removed alone, `gone` removed.
        let info = "\
Transaction ID : 1
Packages Altered:
    Install gone-1.0-1.el9.noarch @baseos
    Install foo-1.0-1.el9.i686 @baseos
--------------------------------------------------------------------------------
Transaction ID : 2
Packages Altered:
    Removed chrony-4.8-1.el9.aarch64 @@System
    Removed foo-1.0-1.el9.aarch64 @@System
Scriptlet output:
   1 warning: /etc/chrony.conf saved as /etc/chrony.conf.rpmsave
--------------------------------------------------------------------------------
Transaction ID : 3
Packages Altered:
    Install chrony-4.8-1.el9.aarch64 @baseos
--------------------------------------------------------------------------------
Transaction ID : 4
Packages Altered:
    Removed rsyslog-8.2510.0-2.el9.aarch64 @@System
    Removed rsyslog-logrotate-8.2510.0-2.el9.aarch64 @@System
Scriptlet output:
   1 warning: /etc/rsyslog.conf saved as /etc/rsyslog.conf.rpmsave
--------------------------------------------------------------------------------
Transaction ID : 5
Packages Altered:
    Removed bind-9.16.23-1.el9.aarch64 @@System
Scriptlet output:
   1 warning: /etc/named.conf saved as /etc/named.conf.rpmsave
--------------------------------------------------------------------------------
Transaction ID : 6
Packages Altered:
    Removed gone-1.0-1.el9.noarch @@System
";
        let leftovers = [
            ("/etc/rsyslog.conf.rpmsave", Some("rsyslog")),
            (
                "/etc/rsyslog-logrotate.conf.rpmsave",
                Some("rsyslog-logrotate"),
            ),
            ("/etc/named.conf.rpmsave", Some("bind")),
            ("/etc/gone.conf.rpmsave", Some("gone")),
            ("/etc/rpcbind.rpmsave", None),
            ("/etc/chrony.conf.rpmsave", None),
            ("/etc/foo.conf.rpmsave", None),
        ];
        let mut exec = dnf_history::with_history_info(MockExecutor::new(), info);
        for (path, _) in leftovers {
            let name = path.strip_prefix("/etc/").expect("under /etc");
            exec = exec
                .with_dir_entry("/etc", name)
                .with_file(path, "edited=yes\n");
        }
        // `chrony` installed again; `foo` still installed for i686.
        let output = inspect_with_installed(&exec, &["chrony", "foo"]);
        let SectionData::Config(section) = output.section else {
            panic!("expected Config section");
        };
        for (path, package) in leftovers {
            let entry = section.files.iter().find(|f| f.path == path);
            assert_eq!(
                entry.map(|f| (&f.kind, f.package.as_deref())),
                package.map(|p| (&ConfigFileKind::Orphaned, Some(p))),
                "{path}"
            );
        }
    }

    /// rpm's `saved as` message in a transaction that also upgraded a
    /// package may be about the upgraded package's config, so it makes
    /// no orphan, even of a removed package the file looks named after.
    #[test]
    fn a_copy_rpm_kept_beside_an_upgrade_is_no_orphan() {
        const COPY: &str = "/etc/foo-bar.conf.rpmsave";
        let info = "\
Transaction ID : 1
Packages Altered:
    Removed  foo-1.0-1.el9.noarch @@System
    Upgrade  foo-bar-2.0-1.el9.noarch @baseos
    Upgraded foo-bar-1.0-1.el9.noarch @@System
Scriptlet output:
   1 warning: /etc/foo-bar.conf saved as /etc/foo-bar.conf.rpmsave
";
        let exec = dnf_history::with_history_info(MockExecutor::new(), info)
            .with_dir_entry("/etc", "foo-bar.conf.rpmsave")
            .with_file(COPY, "edited=yes\n");
        let output = inspect_with_installed(&exec, &["foo-bar"]);
        let SectionData::Config(section) = output.section else {
            panic!("expected Config section");
        };
        let rows: Vec<_> = section.files.iter().filter(|f| f.path == COPY).collect();
        assert!(rows.is_empty(), "{rows:?}");
    }

    /// A history read that stopped early is the config inspector's coded
    /// scan warning, its sentence from the catalog.
    #[test]
    fn an_incomplete_history_read_is_a_scan_warning() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["sync.conf.rpmsave"])
            .with_file("/etc/sync.conf.rpmsave", "edited=yes\n")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    stdout: "     1 | remove | 2026-12-21 13:20 | Removed | 1\n".into(),
                    ..Default::default()
                },
            )
            .with_command(
                "dnf history info 1",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );
        let output = inspect_with_installed(&exec, &[]);
        let codes: Vec<Option<&str>> = output.warnings.iter().map(Warning::code).collect();
        assert_eq!(codes, [Some("dnf_history_incomplete")]);
        let warning = &output.warnings[0];
        assert_eq!(warning.inspector, "config");
        assert_eq!(warning.extra["read"], 0);
        assert_eq!(warning.extra["transactions"], 1);
        assert!(
            warning
                .message
                .starts_with("dnf history info exited with status 1"),
            "{}",
            warning.message
        );
    }

    // ---- Cross-tree symlink advisory tests ----

    #[test]
    fn test_cross_tree_symlink_etc_to_var_emits_advisory() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["mydb"])
            .with_dir("/etc/mydb", vec!["config"])
            .with_link("/etc/mydb/config", "/var/lib/mydb/config")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            let entry = section
                .files
                .iter()
                .find(|f| f.path.contains("mydb/config"))
                .expect("should find cross-tree symlink entry");
            assert!(
                entry.disposition.is_advisory(),
                "cross-tree symlink should be advisory"
            );
            match &entry.disposition {
                Disposition::Informational {
                    advisory:
                        Some(ReportAdvisory {
                            advisory_type,
                            rationale,
                        }),
                } => {
                    assert_eq!(*advisory_type, AdvisoryType::CrossTreeSymlink);
                    assert!(
                        rationale.contains("/etc \u{2192} /var"),
                        "rationale should mention /etc \u{2192} /var, got: {rationale}"
                    );
                }
                _ => panic!("expected Advisory disposition"),
            }
        } else {
            panic!("expected Config section");
        }
    }

    #[test]
    fn test_allowlisted_symlink_skipped() {
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["localtime", "custom.conf"])
            .with_link("/etc/localtime", "/usr/share/zoneinfo/UTC")
            .with_file("/etc/custom.conf", "custom content")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            assert!(
                !section.files.iter().any(|f| f.path.contains("localtime")),
                "allowlisted symlink should be suppressed"
            );
            assert!(
                section.files.iter().any(|f| f.path.contains("custom.conf")),
                "non-symlink file should still appear"
            );
        } else {
            panic!("expected Config section");
        }
    }

    #[test]
    fn test_broken_symlink_emits_advisory() {
        // Symlink loop simulates a broken resolve (resolve_final_target fails)
        let exec = MockExecutor::new()
            .with_dir("/etc", vec!["broken-link"])
            .with_link("/etc/broken-link", "/etc/broken-link")
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = ConfigInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::Config(ref section) = output.section {
            let entry = section
                .files
                .iter()
                .find(|f| f.path.contains("broken-link"))
                .expect("should find broken symlink entry");
            assert!(
                entry.disposition.is_advisory(),
                "broken symlink should be advisory"
            );
            match &entry.disposition {
                Disposition::Informational {
                    advisory: Some(ReportAdvisory { rationale, .. }),
                } => {
                    assert!(
                        rationale.contains("Broken"),
                        "rationale should mention broken, got: {rationale}"
                    );
                }
                _ => panic!("expected Advisory disposition"),
            }
        } else {
            panic!("expected Config section");
        }
    }
}
