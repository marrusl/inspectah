// inspectah-web/src/adapter.rs
//
// Builds a `ViewResponse` from a `RefineSession` by reading session state
// and mapping domain types to presentation-layer DTOs. Produces JSON
// identical to the legacy `build_view_response` in handlers.rs.
//
// Per-section web adapters convert typed domain data from
// `ReferenceProjection` into `ReferenceSection`/`ContextItem` for the wire.

use std::collections::HashMap;
use std::path::Path;

use inspectah_core::locale::{LocaleOutcome, LocaleSettings};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::timezone::TimezoneOutcome;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::group_render::{DegradationReason, GroupRenderState};
use inspectah_core::types::kernelboot::{ArgumentValue, argument_text, value_writable};
use inspectah_core::types::network::IFCFG_DEPRECATION_NOTE;
use inspectah_core::types::nonrpm::FileType;
use inspectah_core::types::ownership::Ownership;
use inspectah_core::types::repo::RepoId;
use inspectah_core::types::rpm::VersionChangeDirection;
use inspectah_core::types::storage::{VarDirBacking, declaring_unit_label};
use inspectah_core::types::units::SystemdDropIn;
use inspectah_core::types::units::{PresetDefault, UnitState};
use inspectah_core::types::{AdvisoryType, Disposition, ReportAdvisory, ShadowType};
use inspectah_pipeline::render::advisory::config_advisories;
use inspectah_pipeline::render::language_packages::language_ecosystem;
use inspectah_pipeline::render::unit_plan::AdvisoryReason;
use inspectah_pipeline::render::var_dirs::EffectiveBacking;
use inspectah_refine::aggregate::variant_ops::value_option_hash;
use inspectah_refine::group_state;
use inspectah_refine::projection::{
    GeneratedTimerView, GenericRefItem, RefContainers, RefKernelBoot, RefLocale, RefNetwork,
    RefServices, RefStorage, RefTimezone, RefVarDirectory, RefVarOutcome, RefVersionChanges,
    ReferenceProjection, ScheduledSource, config_ref_summary,
};
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, RefinedView};

use crate::sysctl_view::project_sysctl;

/// Every DTO this module builds is a single host's view, whose levels are
/// read with `fleet` false (convergence spec § 3.2 rule 2).
const SINGLE_HOST: bool = false;
use crate::web_types::{
    ArgumentValueDto, ConfigFileDto, ContextAdvisory, ContextDecision, ContextItem,
    ContextSubsection, DefaultTargetDto, DropInDecisionDto, FlatpakDecisionDto, GeneratedTimerDto,
    GroupInfo, GroupMemberInfo, KernelArgumentDto, LanguagePackageDto, LanguagePackageEnvDto,
    MachineStateRowDto, PackageProvenance, PackageRowDto, ProvenanceSignalsDto,
    ProvisioningStepDto, QuadletDecisionDto, ReferenceSection, RepoGroupInfo, ServiceDecisionDto,
    TunedDecisionDto, UnmanagedFileGroupDto, UnmanagedFileItemDto, UserGroupDecisionDto,
    ValueOrigin, ValueUnavailable, VersionChangeEntry, ViewResponse,
};

/// Build a complete [`ViewResponse`] from session state.
///
/// This is a pure mapping layer: it reads the session's view, decisions,
/// and baseline summary, then maps each domain type to its DTO counterpart.
/// The output serializes to JSON identical to the legacy handler path.
/// Restore the advisory disposition on every config entry the collector
/// flagged, overwriting whatever the projection left there.
///
/// The view's config entries are classified from the *projected* snapshot.
/// A session autosaved before advisory toggles were refused can still
/// replay one, and `resume_from` restores that timeline without per-op
/// validation. The projection's operator write leaves an informational row
/// as it is, so this restore is defense in depth.
///
/// The original snapshot is authoritative here: a modernization or
/// cross-tree symlink finding is a fact about the host, not a decision the
/// user owns. Taking both the set of advisory paths and their content from a
/// single `config_advisories` call is what keeps the row half and the
/// content half from disagreeing about what a config advisory is.
fn restore_config_advisories(
    config_files: &mut [inspectah_refine::types::RefinedConfig],
    original: &inspectah_core::snapshot::InspectionSnapshot,
) {
    for advisory in config_advisories(original) {
        if let Some(refined) = config_files
            .iter_mut()
            .find(|c| c.entry.path == advisory.path)
        {
            refined.entry.disposition = Disposition::Informational {
                advisory: Some(ReportAdvisory::new(
                    advisory.advisory_type.clone(),
                    advisory.rationale,
                )),
            };
        }
    }
}

pub fn build_web_view(session: &RefineSession) -> ViewResponse {
    let mut view = session.view().clone();
    restore_config_advisories(&mut view.config_files, session.snapshot());
    let decisions = session.decisions();

    // Map repo groups from projection type to DTO. `RepoGroup` (the
    // projection type `decisions.repo_groups` holds) has no effective-member
    // concept of its own, so the three counts below come from
    // `session.repo_effective` directly -- the same § 3.2 source
    // `handlers::build_repo_groups` reads for the aggregate view, which
    // keeps those three fields from diverging between the two surfaces even
    // though `package_count` itself is computed twice (once here, ported
    // into `decisions::build_repo_groups`, and once in `handlers.rs`).
    let repo_groups: Vec<RepoGroupInfo> = decisions
        .repo_groups
        .iter()
        .map(|rg| {
            let effective = session.repo_effective(&RepoId::new(rg.section_id.as_str()));
            RepoGroupInfo {
                section_id: rg.section_id.clone(),
                provenance: rg.provenance,
                is_distro: rg.is_distro,
                tier: rg.tier,
                package_count: rg.package_count,
                effective_member_count: effective.member_count,
                effective_included: effective.included,
                effective_unlisted: effective.unlisted,
                control: rg.control,
                kept: rg.kept,
                carriage_count: rg.carriage_count,
                carriage_included: rg.carriage_included,
                owns: rg.owns.clone(),
            }
        })
        .collect();

    // Map version changes from VersionChange to VersionChangeEntry
    let version_changes: Vec<VersionChangeEntry> = decisions
        .version_changes
        .iter()
        .map(|vc| {
            let dir = match vc.direction {
                VersionChangeDirection::Upgrade => "upgrade",
                VersionChangeDirection::Downgrade => "downgrade",
            };
            VersionChangeEntry {
                name: vc.name.clone(),
                arch: vc.arch.clone(),
                host_version: vc.host_version.clone(),
                base_version: vc.base_version.clone(),
                host_epoch: vc.host_epoch.clone(),
                base_epoch: vc.base_epoch.clone(),
                direction: dir.to_string(),
            }
        })
        .collect();

    // Map service decisions from Refined types to DTOs. A unit's shadow
    // is reported on its drop-in row, not on the state change.
    let unit_states: Vec<ServiceDecisionDto> = decisions
        .unit_states
        .iter()
        .map(|s| ServiceDecisionDto {
            unit: s.unit.as_str().to_owned(),
            kind: s.kind.clone(),
            instance_of: s.instance_of.as_ref().map(|t| t.as_str().to_owned()),
            fragment: s.fragment,
            unit_file_path: s.unit_file_path.clone(),
            declined: s.declined.clone(),
            triage: s.triage.clone(),
            disposition: s.disposition.clone(),
            level: s.disposition.level(SINGLE_HOST),
            advisories: s.advisories.clone(),
            owning_package: s.owning_package.clone(),
            default_state: s.default_state.map(|d| d.to_string()),
            current_state: s.current_state.to_string(),
            also: s.also.clone(),
            install_drop_ins: s.install_drop_ins.clone(),
            required_config: s.required_config.clone(),
            data_paths: s.data_paths.clone(),
        })
        .collect();

    let unit_dropins: Vec<DropInDecisionDto> = decisions
        .unit_dropins
        .iter()
        .map(|d| DropInDecisionDto {
            unit: d.entry.unit.clone(),
            path: d.entry.path.clone(),
            triage: d.triage.clone(),
            disposition: d.entry.disposition.clone(),
            level: d.entry.disposition.level(SINGLE_HOST),
            advisories: drop_in_advisories(&d.entry),
            shadow_type: d
                .entry
                .shadow_type
                .as_ref()
                .and_then(|st| serde_json::to_value(st).ok())
                .and_then(|v| v.as_str().map(|s| s.to_string())),
            kind: d.kind.clone(),
            withheld: d.withheld.clone(),
            config_paths: shadowed_config_paths(
                session.snapshot(),
                &d.entry.path,
                inspectah_core::types::config::ConfigShadow::Units,
            ),
            ownership: d.ownership.clone(),
        })
        .collect();

    // Map container decisions
    let quadlets: Vec<QuadletDecisionDto> = decisions
        .quadlets
        .iter()
        .map(|q| {
            let content = if q.entry.content.is_empty() {
                None
            } else {
                Some(q.entry.content.clone())
            };
            QuadletDecisionDto {
                path: q.entry.path.clone(),
                name: q.entry.name.clone(),
                image: q.entry.image.clone(),
                triage: q.triage.clone(),
                disposition: q.entry.disposition.clone(),
                level: q.entry.disposition.level(SINGLE_HOST),
                advisories: Vec::new(),
                content,
                // Keyed by the row's own path; only an included row
                // offers a unit to withhold.
                withheld: q
                    .entry
                    .disposition
                    .is_included()
                    .then(|| {
                        decisions
                            .quadlet_withheld
                            .iter()
                            .find(|w| w.path == q.entry.path)
                            .map(|w| w.withheld.clone())
                    })
                    .flatten(),
            }
        })
        .collect();

    let flatpaks: Vec<FlatpakDecisionDto> = decisions
        .flatpaks
        .iter()
        .map(|f| FlatpakDecisionDto {
            app_id: f.entry.app_id.clone(),
            remote: f.entry.remote.clone(),
            branch: f.entry.branch.clone(),
            triage: f.triage.clone(),
            disposition: f.entry.disposition.clone(),
            level: f.entry.disposition.level(SINGLE_HOST),
            advisories: Vec::new(),
            lifecycle: "first_boot".to_string(),
        })
        .collect();

    // Map tuned decisions
    let tuned: Vec<TunedDecisionDto> = decisions
        .tuned
        .iter()
        .map(|t| TunedDecisionDto {
            active_profile: t.active_profile.clone(),
            custom_profiles: t.custom_profiles.clone(),
            triage: t.triage.clone(),
            disposition: t.disposition.clone(),
            level: t.disposition.level(SINGLE_HOST),
            advisories: Vec::new(),
        })
        .collect();

    // -- Package groups and provenance ----------------------------------------

    let render_ctx = session.render_context();
    let installed_groups = session
        .snapshot()
        .rpm
        .as_ref()
        .and_then(|r| r.installed_groups.as_deref())
        .unwrap_or(&[]);

    let package_groups: Vec<GroupInfo> = installed_groups
        .iter()
        .map(|group| {
            let render_state = render_ctx
                .group_states
                .get(&group.name)
                .cloned()
                .unwrap_or(GroupRenderState::Renderable);

            let (state_str, degradation_reason) = match &render_state {
                GroupRenderState::Renderable => ("renderable".to_string(), None),
                GroupRenderState::Excluded => ("excluded".to_string(), None),
                GroupRenderState::Ungrouped => ("ungrouped".to_string(), None),
                GroupRenderState::Inert => ("inert".to_string(), None),
                GroupRenderState::Degraded { reason } => {
                    let reason_str = match reason {
                        DegradationReason::MemberExcluded => "member_excluded",
                        DegradationReason::MemberOverridden => "member_overridden",
                        DegradationReason::MultilibConflict => "multilib_conflict",
                        DegradationReason::MemberMissing => "member_missing",
                        DegradationReason::MembershipUnverified => "membership_unverified",
                    };
                    ("degraded".to_string(), Some(reason_str.to_string()))
                }
            };

            // Count locked members by cross-referencing against projected packages
            let projected = session.snapshot_projected();
            let projected_pkgs = projected
                .rpm
                .as_ref()
                .map(|r| &r.packages_added[..])
                .unwrap_or(&[]);

            let locked_count = group
                .members
                .iter()
                .filter(|m| {
                    projected_pkgs
                        .iter()
                        .any(|p| p.name == **m && p.disposition.is_locked())
                })
                .count();

            // The effective set this group's op acts on: present, actionable,
            // not locked (§ 3.7) — the same definition the no-op refusal and
            // group render-state evaluation use.
            let effective = group_state::effective_members(projected_pkgs, &group.members);
            let effective_member_count = effective.len();
            let effective_included = effective
                .iter()
                .filter(|p| p.disposition.is_included())
                .count();

            // A member is in the base image if it's recorded as baseline-
            // suppressed or base-image-only, not merely absent from
            // `packages_added` (position 5). `baseline_suppressed` entries
            // are canonical `name.arch` ids; split on the LAST dot, since
            // package names can contain dots themselves (`java-1.8.0-openjdk`,
            // `python3.11`) while arch values never do.
            let baseline_suppressed_names: std::collections::HashSet<&str> = projected
                .rpm
                .as_ref()
                .and_then(|r| r.baseline_suppressed.as_ref())
                .map(|v| {
                    v.iter()
                        .map(|id| {
                            id.rsplit_once('.')
                                .map_or(id.as_str(), |(name, _arch)| name)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let base_image_only_names: std::collections::HashSet<&str> = projected
                .rpm
                .as_ref()
                .map(|r| r.base_image_only.iter().map(|p| p.name.as_str()).collect())
                .unwrap_or_default();

            // Build member list with overlap detection
            let mut members: Vec<GroupMemberInfo> = group
                .members
                .iter()
                .map(|member_name| {
                    let locked = projected_pkgs
                        .iter()
                        .any(|p| p.name == *member_name && p.disposition.is_locked());
                    let in_base_image = baseline_suppressed_names.contains(member_name.as_str())
                        || base_image_only_names.contains(member_name.as_str());
                    let overlap_groups: Vec<String> = installed_groups
                        .iter()
                        .filter(|other| other.name != group.name)
                        .filter(|other| other.members.contains(member_name))
                        .map(|other| other.name.clone())
                        .collect();
                    GroupMemberInfo {
                        name: member_name.clone(),
                        locked,
                        overlap_groups,
                        in_base_image,
                    }
                })
                .collect();

            // Sort members: new (in_base_image=false) first, then base-image, alphabetical within each
            members.sort_by(|a, b| {
                a.in_base_image
                    .cmp(&b.in_base_image)
                    .then(a.name.cmp(&b.name))
            });

            // Compute added_count
            let added_count = members.iter().filter(|m| !m.in_base_image).count();

            // Optional members the export still installs: the row reads
            // "N optional still included", so an installed optional member
            // the operator excluded, or one not among the added packages,
            // does not count.
            let optional_spillover_count = group
                .optional_installed
                .iter()
                .filter(|name| {
                    projected_pkgs
                        .iter()
                        .any(|p| p.name == **name && p.disposition.is_included())
                })
                .count();

            GroupInfo {
                name: group.name.clone(),
                member_count: members.len(),
                effective_member_count,
                effective_included,
                added_count,
                locked_count,
                optional_spillover_count,
                render_state: state_str,
                degradation_reason,
                members,
            }
        })
        .collect();

    // Build per-package provenance map. For each package in the view,
    // check if it belongs to any group in a non-renderable state.
    let mut package_provenances: HashMap<String, PackageProvenance> = HashMap::new();

    for pkg in &view.packages {
        let pkg_name = &pkg.entry.name;
        let pkg_key = format!("{}.{}", pkg.entry.name, pkg.entry.arch);

        // Check optional_installed membership (any group, any render state)
        if let Some(group) = installed_groups
            .iter()
            .find(|g| g.optional_installed.contains(pkg_name))
        {
            package_provenances.insert(
                pkg_key,
                PackageProvenance {
                    kind: "optional_spillover".to_string(),
                    group_name: group.name.clone(),
                },
            );
            continue;
        }

        // Check ungrouped/degraded membership
        if let Some(group) = installed_groups.iter().find(|g| {
            g.members.contains(pkg_name)
                && matches!(
                    render_ctx.group_states.get(&g.name),
                    Some(GroupRenderState::Ungrouped) | Some(GroupRenderState::Degraded { .. })
                )
        }) {
            let kind = if render_ctx.is_ungrouped(&group.name) {
                "ungrouped_member"
            } else {
                "degraded_member"
            };
            package_provenances.insert(
                pkg_key,
                PackageProvenance {
                    kind: kind.to_string(),
                    group_name: group.name.clone(),
                },
            );
        }
    }

    // -- Language packages (the environments the export renders) -------------

    let snap = session.snapshot();
    let projected = session.snapshot_projected();

    let language_packages: Vec<LanguagePackageEnvDto> = projected
        .non_rpm_software
        .as_ref()
        .map(|nrs| {
            nrs.items
                .iter()
                .filter_map(|item| language_ecosystem(item).map(|eco| (eco, item)))
                .map(|(ecosystem, item)| {
                    let manifest_basis = item
                        .manifest_files
                        .keys()
                        .next()
                        .cloned()
                        .unwrap_or_default();
                    LanguagePackageEnvDto {
                        ecosystem: ecosystem.to_string(),
                        path: item.path.clone(),
                        method: item.method.clone(),
                        packages: item
                            .packages
                            .iter()
                            .map(|p| LanguagePackageDto {
                                name: p.name.clone(),
                                detected_version: p.version.clone(),
                                pinned: p.pinned,
                            })
                            .collect(),
                        confidence: item.confidence.clone(),
                        manifest_basis,
                        disposition: item.disposition.clone(),
                        level: item.disposition.level(SINGLE_HOST),
                        advisories: Vec::new(),
                        has_c_extensions: item.has_c_extensions,
                        system_site_packages: item.system_site_packages,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    // -- Unmanaged files (grouped by parent directory) -----------------------

    let has_unmanaged_scan = snap.unmanaged_files.is_some();

    let unmanaged_files: Vec<UnmanagedFileGroupDto> = snap
        .unmanaged_files
        .as_ref()
        .map(|ufs| {
            // Group files by parent directory
            let mut groups: HashMap<String, Vec<UnmanagedFileItemDto>> = HashMap::new();
            for file in &ufs.items {
                let dir = Path::new(&file.path)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "/".to_string());
                let (uid, gid, permissions) = unmanaged_file_ownership(snap, &file.path);
                groups.entry(dir).or_default().push(UnmanagedFileItemDto {
                    path: file.path.clone(),
                    size: file.size,
                    is_var_path: file.under_var,
                    disposition: file.disposition.clone(),
                    level: file.disposition.level(SINGLE_HOST),
                    advisories: Vec::new(),
                    provenance: ProvenanceSignalsDto {
                        file_type: file_type_str(&file.file_type),
                        last_modified: file.provenance.last_modified,
                        uid,
                        gid,
                        permissions,
                        mutability: file.provenance.mutable,
                        writable_mount: file.provenance.writable_mount,
                        service_working_dir: file.provenance.service_working_dir,
                    },
                    // Keyed by the row's own path as recorded; only an
                    // included row offers a file to withhold.
                    withheld: file
                        .disposition
                        .is_included()
                        .then(|| {
                            decisions
                                .unmanaged_withheld
                                .iter()
                                .find(|w| w.path == file.path)
                                .map(|w| w.withheld.clone())
                        })
                        .flatten(),
                    ownership: inspectah_refine::projection::row_ownership(snap, &file.path),
                });
            }
            let mut result: Vec<UnmanagedFileGroupDto> = groups
                .into_iter()
                .map(|(directory, items)| UnmanagedFileGroupDto { directory, items })
                .collect();
            result.sort_by(|a, b| a.directory.cmp(&b.directory));
            result
        })
        .unwrap_or_default();

    let RefinedView {
        packages,
        config_files,
        containerfile_preview,
        stats,
        repo_effective: _,
        repo_states: _,
        repo_owned,
        generation,
    } = view;
    // `config_withheld` holds one entry per included config row, found by
    // the row's own `path`, and its value depends on that path alone (the
    // stager decides by destination). So an included row takes the entry
    // at its path, and an excluded row, which offers no file, takes none,
    // even when an included variant shares its path.
    let config_files = config_files
        .into_iter()
        .map(|row| {
            let withheld = row
                .entry
                .disposition
                .is_included()
                .then(|| {
                    decisions
                        .config_withheld
                        .iter()
                        .find(|c| c.path == row.entry.path)
                        .map(|c| c.withheld.clone())
                })
                .flatten();
            ConfigFileDto {
                level: row.entry.disposition.level(SINGLE_HOST),
                advisories: Vec::new(),
                row,
                withheld,
            }
        })
        .collect();
    let packages = packages
        .into_iter()
        .map(|row| PackageRowDto {
            level: row.entry.disposition.level(SINGLE_HOST),
            advisories: Vec::new(),
            row,
        })
        .collect();

    let projected = session.snapshot_projected();
    ViewResponse {
        packages,
        config_files,
        containerfile_preview,
        stats,
        generation,
        autosave: session.autosave_state().clone(),
        repo_groups,
        repo_owned,
        baseline_summary: decisions.baseline_summary.clone(),
        version_changes,
        unit_states,
        unit_dropins,
        mount_findings: decisions.mount_findings.clone(),
        manual_links: decisions.manual_links.clone(),
        undetermined_installs: decisions.undetermined_installs.clone(),
        default_target: decisions.default_target.as_ref().map(|t| DefaultTargetDto {
            target: t.target.clone(),
            disposition: t.disposition.clone(),
            level: t.disposition.level(SINGLE_HOST),
            advisories: Vec::new(),
            declined: t.declined.clone(),
        }),
        quadlets,
        flatpaks,
        declined_generated: decisions.declined_generated.clone(),
        generated_timers: generated_timer_dtos(&decisions.generated_timers),
        sysctl: project_sysctl(&projected),
        tuned,
        kernel_arguments: kernel_argument_dtos(&projected),
        users_groups_decisions: decisions
            .users_groups
            .iter()
            .map(|row| UserGroupDecisionDto {
                level: row.disposition.level(SINGLE_HOST),
                advisories: Vec::new(),
                row: row.clone(),
            })
            .collect(),
        local_user_delivery: decisions.local_user_delivery,
        preserved_hash_in_image: decisions.preserved_hash_in_image,
        package_groups,
        package_provenances,
        not_carried_packages: decisions.not_carried.clone(),
        not_carried_notice: decisions.not_carried_notice.clone(),
        tmpfiles_missing_owners: decisions.tmpfiles_missing_owners.clone(),
        tmpfiles_owner_remedy: (!decisions.tmpfiles_missing_owners.is_empty())
            .then(inspectah_pipeline::render::tmpfiles_accounts::remedy_text),
        session_is_sensitive: decisions.is_sensitive,
        language_packages,
        unmanaged_files,
        has_unmanaged_scan,
        machine_state: machine_state_rows(&projected),
        machine_state_steps: machine_state_steps(&projected),
        machine_state_notices: inspectah_pipeline::render::machine_state::export_notices(
            &projected,
        ),
    }
}

/// The view's machine-state rows, from the projected snapshot: the same
/// rows every export surface reads ([`inspectah_pipeline::render::machine_state::class_rows`]).
/// A row whose content the snapshot holds is offered at its member's
/// level, with its config `item_id`; every other row is `never`, with no
/// The paths of the config rows at `path`'s destination that `shadow`
/// shadows, sorted: the spellings a client joins a shadowed config row on,
/// so it never normalizes a path itself.
pub(crate) fn shadowed_config_paths(
    snap: &inspectah_core::snapshot::InspectionSnapshot,
    path: &str,
    shadow: inspectah_core::types::config::ConfigShadow,
) -> Vec<String> {
    use inspectah_core::types::destination::Destination;
    let Ok(dest) = Destination::new(path) else {
        return Vec::new();
    };
    let paths: std::collections::BTreeSet<String> = snap
        .config
        .iter()
        .flat_map(|c| &c.files)
        .filter(|f| f.shadowed_by.as_ref() == Some(&shadow))
        .filter(|f| Destination::new(&f.path).is_ok_and(|d| d == dest))
        .map(|f| f.path.clone())
        .collect();
    paths.into_iter().collect()
}

/// `item_id`, so a correct client never posts it.
pub fn machine_state_rows(snap: &InspectionSnapshot) -> Vec<MachineStateRowDto> {
    machine_state_rows_at(snap, SINGLE_HOST)
}

/// The machine-state rows with each row's level read for a fleet when
/// `fleet` is set: a member that names the machine is `warn` there,
/// whatever its single-host level (spec § 6.9, decision 37). The fleet's
/// own fields are added by the aggregate handler.
pub(crate) fn machine_state_rows_at(
    snap: &InspectionSnapshot,
    fleet: bool,
) -> Vec<MachineStateRowDto> {
    use inspectah_core::types::machine_state::{MachineStateMember, OverrideLevel};
    let base = inspectah_pipeline::render::machine_state::base_release(snap);
    inspectah_pipeline::render::machine_state::class_rows(snap)
        .into_iter()
        .map(|row| {
            // A row that holds content is offered at its disposition's
            // level; a withheld row has no disposition and is `never`.
            let override_level = row
                .disposition
                .map_or(OverrideLevel::Never, |d| d.level(fleet));
            MachineStateRowDto {
                path: row.path.to_string(),
                member: row.member,
                reason: row.member.reason(),
                names_machine: matches!(
                    row.member,
                    MachineStateMember::Carriable(member) if member.names_machine()
                ),
                override_level,
                disposition: row.disposition.cloned(),
                // No carry advisory applies to a single host's
                // machine-state row; the fleet's are added with its rows.
                advisories: row.disposition.map(|_| Vec::new()),
                content_captured: row.content_captured,
                mode: row.mode.map(|m| format!("{m:04o}")),
                size: row.size,
                notice: row.member.notice(base).into(),
                item_id: matches!(override_level, OverrideLevel::Plain | OverrideLevel::Warn).then(
                    || ItemId::Config {
                        path: row.path.to_string(),
                    },
                ),
                variants: None,
                values: None,
                hosts: None,
                unread_hosts: None,
                absent_hosts: None,
                prevalence: None,
            }
        })
        .collect()
}

/// The view's owed provisioning steps, as the export lists them.
pub fn machine_state_steps(snap: &InspectionSnapshot) -> Vec<ProvisioningStepDto> {
    inspectah_pipeline::render::machine_state::provisioning_steps(snap)
        .into_iter()
        .map(|(step, paths)| ProvisioningStepDto {
            step,
            command: step.command().to_string(),
            paths: paths.into_iter().map(str::to_string).collect(),
        })
        .collect()
}

/// Each generated-timer row's decision, with the excluded cron job that
/// excludes a record of its name, read from that record's
/// `cron_job_excluded` reason: the projection writes it on every record
/// whose cron job is excluded, the test the session applies before it
/// refuses to include the row.
fn generated_timer_dtos(views: &[GeneratedTimerView]) -> Vec<GeneratedTimerDto> {
    views
        .iter()
        .map(|view| GeneratedTimerDto {
            name: view.name.clone(),
            disposition: view.disposition.clone(),
            level: view.disposition.level(SINGLE_HOST),
            advisories: Vec::new(),
            cron_job_excluded: view.cron_job_excluded.clone(),
        })
        .collect()
}

/// A single host's kernel argument rows, from the projected snapshot's
/// tallies in tally order (kernel argument rows spec § 6.3). An aggregate
/// session sends none: a fleet tally holds a value per group of hosts, not
/// one host's own value, and `/api/aggregate/view` serves the fleet's
/// arguments (plan, implementation choice 4).
fn kernel_argument_dtos(snap: &InspectionSnapshot) -> Vec<KernelArgumentDto> {
    if snap.aggregate_meta.is_some() {
        return Vec::new();
    }
    snap.kernel_boot
        .iter()
        .flat_map(|k| &k.argument_tallies)
        .filter_map(|tally| {
            // A single host's tally holds exactly one value, the host's
            // (§ 5.1); the load checks refuse a snapshot without it.
            let observed = &tally.values.first()?.value;
            let selected = tally.selected.value();
            Some(KernelArgumentDto {
                name: tally.name.clone(),
                disposition: tally.disposition.clone(),
                level: tally.disposition.level(SINGLE_HOST),
                observed: argument_value_dto(&tally.name, observed, false),
                selected: argument_value_dto(&tally.name, selected, tally.selected.is_typed()),
            })
        })
        .collect()
}

/// One kernel argument value as the row shows it: its hash, its text as
/// written, and whether it was typed or cannot be written.
fn argument_value_dto(name: &str, value: &ArgumentValue, typed: bool) -> ArgumentValueDto {
    ArgumentValueDto {
        hash: value_option_hash(value).as_str().to_owned(),
        text: argument_text(name, value),
        typed: typed.then_some(ValueOrigin::TypedValue),
        unavailable: (!value_writable(name, value))
            .then_some(ValueUnavailable::UnwritableKernelArgument),
    }
}

/// A drop-in row's carry advisories: `full_shadow` when the file replaces
/// the vendor unit of the same name.
pub(crate) fn drop_in_advisories(entry: &SystemdDropIn) -> Vec<CarryAdvisory> {
    match entry.shadow_type {
        Some(ShadowType::FullShadow) => vec![CarryAdvisory::FullShadow],
        Some(ShadowType::DropIn) | None => Vec::new(),
    }
}

// =========================================================================
// Reference section adapters
//
// Each adapter takes typed domain data from ReferenceProjection and
// produces ReferenceSection/ContextItem for the wire.  Presentation logic
// (subtitles, searchable_text, display_name, empty_reason strings) is
// ported from each normalize_* function in handlers.rs.
// =========================================================================

// -- FileType helper -------------------------------------------------------

/// Map a `FileType` enum variant to the snake_case string the frontend expects.
/// An unmanaged file's owner uid, group gid and `permissions` text for
/// the API, from its record in `ownership.paths`. `permissions` is the
/// octal mode with one leading `0`, as the scan wrote it from `stat`'s
/// `%a` (`"0644"`, `"04750"`). A file recorded `Unknown`, a symlink and a
/// path with no record give `(0, 0, "")`, what a failed `stat` gave.
pub(crate) fn unmanaged_file_ownership(
    snap: &InspectionSnapshot,
    path: &str,
) -> (u32, u32, String) {
    match snap
        .ownership
        .as_ref()
        .and_then(|section| section.host_ownership(path))
    {
        Some(Ownership::Recorded { owner, group, mode }) => {
            (owner.id(), group.id(), format!("0{:o}", mode.bits()))
        }
        _ => (0, 0, String::new()),
    }
}

fn file_type_str(ft: &FileType) -> String {
    match ft {
        FileType::ElfBinary => "elf_binary".to_string(),
        FileType::Jar => "jar".to_string(),
        FileType::Script => "script".to_string(),
        FileType::DataFile => "data_file".to_string(),
        FileType::Config => "config".to_string(),
        FileType::Symlink => "symlink".to_string(),
        FileType::Other => "other".to_string(),
    }
}

// -- Decision helper -------------------------------------------------------

/// The decision a reference row carries, or `None` when the row is not
/// where the decision is made.
///
/// Only a decided or locked row is decided on its row. An informational
/// row is non-toggleable (§ 3.5), and a row that rendered a decision for
/// one would offer a control the server refuses.
fn context_decision(item_id: ItemId, disposition: &Disposition) -> Option<ContextDecision> {
    match disposition {
        // A machine-state row is decided in the view's own
        // `machine_state` list, never on a reference row.
        Disposition::Decided { .. } if disposition.is_machine_state() => None,
        Disposition::Decided { .. } | Disposition::Locked { .. } => Some(ContextDecision {
            item_id,
            disposition: disposition.clone(),
            level: disposition.level(SINGLE_HOST),
        }),
        Disposition::Informational { .. } => None,
    }
}

// -- Services --------------------------------------------------------------

/// Map a (current_state, default_state) pair to a human-readable subtitle.
///
/// Ported from `typed_service_subtitle` in handlers.rs.
fn typed_service_subtitle(current: UnitState, default: Option<PresetDefault>) -> String {
    match (current, default) {
        (UnitState::Enabled, Some(PresetDefault::Disable)) => {
            "enabled (diverges from preset: disable)".to_string()
        }
        (UnitState::Disabled, Some(PresetDefault::Enable)) => {
            "disabled (diverges from preset: enable)".to_string()
        }
        (UnitState::Masked, Some(PresetDefault::Enable)) => {
            "masked (preset default: enable)".to_string()
        }
        (UnitState::Masked, Some(PresetDefault::Disable)) => {
            "masked (preset default: disable)".to_string()
        }
        (UnitState::Masked, None) => "masked (no preset rule)".to_string(),
        (state, Some(d)) => format!("{} (diverges from preset: {})", state, d),
        (state, None) => format!("{} (no preset rule)", state),
    }
}

/// Derive the implied action string from a UnitState.
///
/// Mirrors `UnitStateChange::implied_action().to_string()`.
fn implied_action_str(state: UnitState) -> &'static str {
    match state {
        UnitState::Enabled => "enable",
        UnitState::Disabled => "disable",
        UnitState::Masked => "mask",
    }
}

pub fn web_services_section(data: &RefServices) -> ReferenceSection {
    let mut items = Vec::new();
    let mut subsections = Vec::new();

    // 1. Divergent items — typed subtitles
    for svc in &data.divergent {
        let subtitle = typed_service_subtitle(svc.current_state, svc.default_state);
        let dropin_detail = if svc.dropin_contents.is_empty() {
            None
        } else {
            Some(svc.dropin_contents.join("\n---\n"))
        };
        let state_str = svc.current_state.to_string();
        let action_str = implied_action_str(svc.current_state);
        let default_str = svc
            .default_state
            .map(|d| d.to_string())
            .unwrap_or_else(|| "none".to_string());
        let mut search = format!("{} {} {} {}", svc.unit, state_str, default_str, action_str);
        if let Some(pkg) = &svc.owning_package {
            search.push(' ');
            search.push_str(pkg);
        }
        items.push(ContextItem {
            id: svc.unit.clone(),
            title: svc.unit.clone(),
            subtitle: Some(subtitle),
            detail: dropin_detail,
            searchable_text: search,
            ..Default::default()
        });
    }

    // 2. Preset-matched with drop-in (visible with annotation)
    for svc in &data.preset_matched_with_dropins {
        let state = svc.current_state.to_string();
        let detail = if svc.dropin_contents.is_empty() {
            None
        } else {
            Some(svc.dropin_contents.join("\n---\n"))
        };
        items.push(ContextItem {
            id: svc.unit.clone(),
            title: svc.unit.clone(),
            subtitle: Some(format!("{} (matches preset, has drop-in override)", state)),
            detail,
            searchable_text: format!("{} {} drop-in override", svc.unit, state),
            ..Default::default()
        });
    }

    // 3. Preset-unknown enabled units
    for svc in &data.preset_unknown_enabled {
        let dropin_detail = if svc.dropin_contents.is_empty() {
            None
        } else {
            Some(svc.dropin_contents.join("\n---\n"))
        };
        items.push(ContextItem {
            id: svc.unit.clone(),
            title: svc.unit.clone(),
            subtitle: Some("enabled (no preset rule)".into()),
            detail: dropin_detail,
            searchable_text: format!("{} enabled no preset rule", svc.unit),
            ..Default::default()
        });
    }

    // 4. Preset-unknown disabled units
    for svc in &data.preset_unknown_disabled {
        items.push(ContextItem {
            id: svc.unit.clone(),
            title: svc.unit.clone(),
            subtitle: Some("disabled (no preset rule)".into()),
            detail: None,
            searchable_text: format!("{} disabled no preset rule", svc.unit),
            ..Default::default()
        });
    }

    // 5. Standalone drop-ins
    for d in &data.standalone_dropins {
        items.push(ContextItem {
            id: format!("dropin-{}", d.unit),
            title: format!("{} (drop-in)", d.unit),
            subtitle: Some("drop-in override".into()),
            detail: Some(d.content.clone()),
            searchable_text: format!("{} drop-in", d.unit),
            ..Default::default()
        });
    }

    // -- Subsections --

    // Omitted services (owning package excluded, or proven absent)
    if !data.omitted.is_empty() {
        let omission_items: Vec<ContextItem> = data
            .omitted
            .iter()
            .map(|o| ContextItem {
                id: format!("omitted-{}", o.unit),
                title: o.unit.clone(),
                subtitle: Some(o.reason.describe()),
                detail: None,
                searchable_text: format!("{} omitted {}", o.unit, o.package),
                ..Default::default()
            })
            .collect();
        subsections.push(ContextSubsection {
            id: "omitted_services".to_string(),
            display_name: Some("Omitted Services".to_string()),
            items: omission_items,
        });
    }

    // Service advisories (presence uncertain)
    if !data.advisories.is_empty() {
        let advisory_items: Vec<ContextItem> = data
            .advisories
            .iter()
            .map(|a| {
                let reasons_str: Vec<&str> = a
                    .reasons
                    .iter()
                    .map(|r| match r {
                        AdvisoryReason::PackageUnreachable => "package unreachable",
                        AdvisoryReason::BaselineUnavailable => "baseline unavailable",
                    })
                    .collect();
                ContextItem {
                    id: format!("advisory-{}", a.unit),
                    title: a.unit.clone(),
                    subtitle: Some(format!(
                        "package '{}': {}",
                        a.owning_package,
                        reasons_str.join("; ")
                    )),
                    detail: None,
                    searchable_text: format!(
                        "{} advisory {} {}",
                        a.unit,
                        a.owning_package,
                        reasons_str.join(" ")
                    ),
                    ..Default::default()
                }
            })
            .collect();
        subsections.push(ContextSubsection {
            id: "service_advisories".to_string(),
            display_name: Some("Service Advisories".to_string()),
            items: advisory_items,
        });
    }

    // Service warnings (from collector)
    if !data.warnings.is_empty() {
        let warning_items: Vec<ContextItem> = data
            .warnings
            .iter()
            .map(|w| ContextItem {
                id: format!("warning-{}", w.unit),
                title: w.unit.clone(),
                subtitle: Some(w.message.clone()),
                detail: None,
                searchable_text: format!("warning {}", w.message),
                ..Default::default()
            })
            .collect();
        subsections.push(ContextSubsection {
            id: "service_warnings".to_string(),
            display_name: Some("Service Warnings".to_string()),
            items: warning_items,
        });
    }

    ReferenceSection {
        id: "units".to_string(),
        display_name: Some("Services".to_string()),
        items,
        subsections,
        empty_reason: None,
        has_ifcfg: false,
        ifcfg_note: None,
    }
}

// -- Version changes -------------------------------------------------------

/// Format an epoch+version pair, showing epochs only when they differ.
///
/// Ported from `format_evr_pair` in handlers.rs.
fn format_evr_pair(
    base_epoch: &str,
    base_version: &str,
    host_epoch: &str,
    host_version: &str,
) -> (String, String) {
    fn norm(e: &str) -> &str {
        if e.is_empty() { "0" } else { e }
    }
    let base_norm = norm(base_epoch);
    let host_norm = norm(host_epoch);
    let show_epoch = base_norm != host_norm || base_norm != "0";

    let fmt = |epoch: &str, version: &str| -> String {
        if show_epoch {
            let e = if epoch.is_empty() { "0" } else { epoch };
            format!("{}:{}", e, version)
        } else {
            version.to_string()
        }
    };

    (fmt(base_epoch, base_version), fmt(host_epoch, host_version))
}

pub fn web_version_changes_section(data: &RefVersionChanges) -> ReferenceSection {
    use inspectah_refine::projection::EmptyReason;

    // Three-state empty reason
    if data.downgrades.is_empty() && data.upgrades.is_empty() {
        let reason = data.empty_reason.as_ref().map(|r| {
            match r {
                EmptyReason::DataUnavailable => EMPTY_DATA_UNAVAILABLE,
                EmptyReason::ZeroDrift => EMPTY_ZERO_DRIFT,
            }
            .to_string()
        });
        return ReferenceSection {
            id: "version_changes".to_string(),
            display_name: Some("Version Changes".to_string()),
            items: Vec::new(),
            subsections: Vec::new(),
            empty_reason: reason,
            has_ifcfg: false,
            ifcfg_note: None,
        };
    }

    let mut items = Vec::new();
    for vc in data.downgrades.iter().chain(data.upgrades.iter()) {
        let (base_fmt, host_fmt) = format_evr_pair(
            &vc.base_epoch,
            &vc.base_version,
            &vc.host_epoch,
            &vc.host_version,
        );
        let dir_label = match vc.direction {
            VersionChangeDirection::Downgrade => "downgrade",
            VersionChangeDirection::Upgrade => "upgrade",
        };
        let prefix = match vc.direction {
            VersionChangeDirection::Downgrade => "\u{25BC} ",
            VersionChangeDirection::Upgrade => "",
        };
        let title = format!("{}{}.{}", prefix, vc.name, vc.arch);
        let subtitle = format!("{} \u{2192} {} ({})", host_fmt, base_fmt, dir_label);
        let searchable = format!("{} {} {}", vc.name, vc.arch, dir_label);

        items.push(ContextItem {
            id: format!("{}.{}", vc.name, vc.arch),
            title,
            subtitle: Some(subtitle),
            detail: None,
            searchable_text: searchable,
            ..Default::default()
        });
    }

    ReferenceSection {
        id: "version_changes".to_string(),
        display_name: Some("Version Changes".to_string()),
        items,
        subsections: Vec::new(),
        empty_reason: None,
        has_ifcfg: false,
        ifcfg_note: None,
    }
}

// -- Containers ------------------------------------------------------------

pub fn web_containers_section(data: &RefContainers) -> ReferenceSection {
    let mut items = Vec::new();

    // QuadletUnit
    for q in &data.quadlets {
        let mut search = format!("{} {} {}", q.name, q.image, q.path);
        if !q.ports.is_empty() {
            search.push(' ');
            search.push_str(&q.ports.join(" "));
        }
        if !q.volumes.is_empty() {
            search.push(' ');
            search.push_str(&q.volumes.join(" "));
        }
        items.push(ContextItem {
            id: q.name.clone(),
            title: q.name.clone(),
            subtitle: Some(q.image.clone()),
            detail: Some(q.content.clone()),
            searchable_text: search,
            ..Default::default()
        });
    }

    // ComposeFile
    for cf in &data.compose_files {
        let basename = Path::new(&cf.path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| cf.path.clone());
        let service_names: Vec<&str> = cf.services.iter().map(|s| s.service.as_str()).collect();
        let subtitle = service_names.join(", ");
        let mut search = format!("{} {}", cf.path, service_names.join(" "));
        // Append image refs for searchability
        for svc in &cf.services {
            if !svc.image.is_empty() {
                search.push(' ');
                search.push_str(&svc.image);
            }
        }
        items.push(ContextItem {
            id: cf.path.clone(),
            title: basename,
            subtitle: Some(subtitle),
            detail: None,
            searchable_text: search,
            ..Default::default()
        });
    }

    // RunningContainer
    for rc in &data.running_containers {
        let subtitle = format!("{} ({})", rc.image, rc.status);
        let mut detail_parts = Vec::new();
        if !rc.env.is_empty() {
            detail_parts.push(format!("env: {}", rc.env.join(", ")));
        }
        if !rc.mounts.is_empty() {
            let mount_strs: Vec<String> = rc
                .mounts
                .iter()
                .map(|m| format!("{} {}:{}", m.mount_type, m.source, m.destination))
                .collect();
            detail_parts.push(format!("mounts: {}", mount_strs.join("; ")));
        }
        let detail = if detail_parts.is_empty() {
            None
        } else {
            Some(detail_parts.join("\n"))
        };
        let mut search = format!("{} {} {}", rc.name, rc.image, rc.status);
        if !rc.restart_policy.is_empty() {
            search.push(' ');
            search.push_str(&rc.restart_policy);
        }
        items.push(ContextItem {
            id: rc.id.clone(),
            title: rc.name.clone(),
            subtitle: Some(subtitle),
            detail,
            searchable_text: search,
            ..Default::default()
        });
    }

    // FlatpakApp
    for fa in &data.flatpaks {
        let mut search = fa.app_id.clone();
        search.push(' ');
        search.push_str(&fa.origin);
        search.push(' ');
        search.push_str(&fa.branch);
        if !fa.remote.is_empty() {
            search.push(' ');
            search.push_str(&fa.remote);
        }
        if !fa.remote_url.is_empty() {
            search.push(' ');
            search.push_str(&fa.remote_url);
        }
        items.push(ContextItem {
            id: fa.app_id.clone(),
            title: fa.app_id.clone(),
            subtitle: Some(format!("{}/{}", fa.origin, fa.branch)),
            detail: None,
            searchable_text: search,
            ..Default::default()
        });
    }

    crate::web_types::reference_section("containers", "Containers", items)
}

// -- Kernel & Boot ---------------------------------------------------------

/// The id of the Kernel & Boot row for the locale the image gets.
const LOCALE_ROW_ID: &str = "locale";

/// The id of the Defaults / Context row for the host's locale settings
/// the Containerfile refuses to write.
const LOCALE_NOT_WRITTEN_ROW_ID: &str = "locale_not_written";

/// A Kernel & Boot locale row listing `settings`, `LANG` first, or no
/// subtitle when there are none (the export empties the base's file). It
/// has no control: what the image gets follows from the host and the
/// base alone ([`inspectah_core::locale::locale_outcome`]).
fn locale_item(id: &str, settings: &LocaleSettings) -> ContextItem {
    let text = settings.assignments().collect::<Vec<_>>().join(", ");
    ContextItem {
        id: id.to_string(),
        title: "Locale".to_string(),
        subtitle: (!text.is_empty()).then(|| text.clone()),
        detail: None,
        searchable_text: text,
        ..Default::default()
    }
}

/// The id of the Kernel & Boot row for the host's timezone.
const TIMEZONE_ROW_ID: &str = "timezone";

/// The id of the Defaults / Context row for a host timezone the
/// Containerfile refuses to link.
const TIMEZONE_NOT_WRITTEN_ROW_ID: &str = "timezone_not_written";

/// A Kernel & Boot timezone row naming `zone`. It has no control: what
/// the image gets follows from the host alone
/// ([`inspectah_core::timezone::timezone_outcome`]).
fn timezone_item(id: &str, zone: &str) -> ContextItem {
    ContextItem {
        id: id.to_string(),
        title: "Timezone".to_string(),
        subtitle: Some(zone.to_string()),
        detail: None,
        searchable_text: zone.to_string(),
        ..Default::default()
    }
}

/// Characters of kernel cmdline a row subtitle shows before it is cut.
const CMDLINE_SUBTITLE_MAX_CHARS: usize = 80;
/// Characters kept when a cmdline subtitle is cut, leaving room for "...".
const CMDLINE_SUBTITLE_KEPT_CHARS: usize = 77;

/// The kernel cmdline as a row subtitle: whole when it fits, otherwise
/// its first characters and an ellipsis. Counts and cuts by `char`, not
/// byte: the cmdline is host text, and a byte cut inside a multibyte
/// character panics while the session lock is held, poisoning it.
fn cmdline_subtitle(cmdline: &str) -> String {
    match cmdline.char_indices().nth(CMDLINE_SUBTITLE_MAX_CHARS) {
        Some(_) => {
            let cut = cmdline
                .char_indices()
                .nth(CMDLINE_SUBTITLE_KEPT_CHARS)
                .map_or(cmdline.len(), |(at, _)| at);
            format!("{}...", &cmdline[..cut])
        }
        None => cmdline.to_string(),
    }
}

pub fn web_kernel_boot_section(data: &RefKernelBoot) -> ReferenceSection {
    let mut subsections = Vec::new();

    // Customizations subsection
    let mut custom_items = Vec::new();

    // tuned_active → customizations
    if let Some(tuned) = &data.tuned_active {
        custom_items.push(ContextItem {
            id: "tuned_active".to_string(),
            title: "Active tuned profile".to_string(),
            subtitle: Some(tuned.clone()),
            detail: None,
            searchable_text: tuned.clone(),
            decision: context_decision(ItemId::TunedSelection, &data.tuned_disposition),
            ..Default::default()
        });
    }

    // locale → customizations: the settings the Containerfile writes, or
    // an emptied file
    match &data.locale {
        Some(RefLocale::Export(LocaleOutcome::Write { written, .. })) if !written.is_empty() => {
            custom_items.push(locale_item(LOCALE_ROW_ID, written));
        }
        Some(RefLocale::Export(LocaleOutcome::Clear { .. })) => {
            custom_items.push(locale_item(LOCALE_ROW_ID, &LocaleSettings::default()));
        }
        _ => {}
    }

    // timezone → customizations: the zone the Containerfile links
    if let Some(RefTimezone::Export(TimezoneOutcome::Link(zone))) = &data.timezone {
        custom_items.push(timezone_item(TIMEZONE_ROW_ID, zone));
    }

    // The kernel and boot config files live in `config.files`. These
    // rows point at the Configuration Files row that decides each one:
    // the title is the whole path, because two profiles named
    // `tuned.conf` read alike as basenames, and the content is not
    // repeated here because the row that can be decided holds it.
    for entry in &data.customizations_from_config {
        custom_items.push(ContextItem {
            id: entry.path.clone(),
            title: entry.path.clone(),
            subtitle: Some(config_ref_summary(entry)),
            detail: None,
            searchable_text: entry.path.clone(),
            // Only an Actionable entry gets a control here; an advisory or
            // shadowed entry gets none, and the subtitle names where the
            // file is decided.
            decision: context_decision(
                ItemId::Config {
                    path: entry.path.clone(),
                },
                &entry.disposition,
            ),
            ..Default::default()
        });
    }

    if !custom_items.is_empty() {
        subsections.push(ContextSubsection {
            id: "customizations".to_string(),
            display_name: Some("Customizations".to_string()),
            items: custom_items,
        });
    }

    // Defaults / Context subsection
    let mut default_items = Vec::new();

    // cmdline → defaults_context
    if let Some(cmdline) = &data.cmdline {
        let subtitle = Some(cmdline_subtitle(cmdline));
        default_items.push(ContextItem {
            id: "cmdline".to_string(),
            title: "Kernel cmdline".to_string(),
            subtitle,
            detail: Some(cmdline.clone()),
            searchable_text: cmdline.clone(),
            ..Default::default()
        });
    }

    // locale → defaults_context: the base already has it, or the
    // settings the Containerfile refuses to write
    match &data.locale {
        Some(RefLocale::MatchesBase(settings)) => {
            default_items.push(locale_item(LOCALE_ROW_ID, settings));
        }
        Some(RefLocale::Export(LocaleOutcome::Write { refused, .. })) if !refused.is_empty() => {
            default_items.push(locale_item(LOCALE_NOT_WRITTEN_ROW_ID, refused));
        }
        _ => {}
    }

    // timezone → defaults_context: the base's zone, or one the
    // Containerfile refuses to link
    match &data.timezone {
        Some(RefTimezone::MatchesBase(zone)) => {
            default_items.push(timezone_item(TIMEZONE_ROW_ID, zone));
        }
        Some(RefTimezone::Export(TimezoneOutcome::Refused(zone))) => {
            default_items.push(timezone_item(TIMEZONE_NOT_WRITTEN_ROW_ID, zone));
        }
        _ => {}
    }

    // alternatives → defaults_context
    for ae in &data.alternatives {
        default_items.push(ContextItem {
            id: ae.name.clone(),
            title: ae.name.clone(),
            subtitle: Some(format!("{} ({})", ae.path, ae.status)),
            detail: None,
            searchable_text: format!("{} {} {}", ae.name, ae.path, ae.status),
            ..Default::default()
        });
    }

    if !default_items.is_empty() {
        subsections.push(ContextSubsection {
            id: "defaults_context".to_string(),
            display_name: Some("Defaults / Context".to_string()),
            items: default_items,
        });
    }

    ReferenceSection {
        id: "kernel_boot".to_string(),
        display_name: Some("Kernel & Boot".to_string()),
        items: Vec::new(),
        subsections,
        empty_reason: None,
        has_ifcfg: false,
        ifcfg_note: None,
    }
}

// -- Network ---------------------------------------------------------------

pub fn web_network_section(data: &RefNetwork) -> ReferenceSection {
    let mut subsections = Vec::new();

    // 1. Connections subsection
    let mut connections_items = Vec::new();
    for conn in &data.connections {
        connections_items.push(ContextItem {
            id: conn.name.clone(),
            title: conn.name.clone(),
            subtitle: Some(format!("{} ({})", conn.conn_type, conn.method)),
            detail: None,
            searchable_text: format!(
                "{} {} {} {}",
                conn.name, conn.conn_type, conn.method, conn.path
            ),
            ..Default::default()
        });
    }
    if !connections_items.is_empty() {
        subsections.push(ContextSubsection {
            id: "connections".to_string(),
            display_name: Some("Connections".to_string()),
            items: connections_items,
        });
    }

    // 2. Firewall subsection (zones + direct rules)
    let mut firewall_items = Vec::new();
    for zone in &data.firewall_zones {
        let mut summary_parts = Vec::new();
        if !zone.services.is_empty() {
            summary_parts.push(format!("services: {}", zone.services.join(", ")));
        }
        if !zone.ports.is_empty() {
            summary_parts.push(format!("ports: {}", zone.ports.join(", ")));
        }
        let subtitle = if summary_parts.is_empty() {
            None
        } else {
            Some(summary_parts.join("; "))
        };
        firewall_items.push(ContextItem {
            id: zone.name.clone(),
            title: zone.name.clone(),
            subtitle,
            detail: Some(zone.content.clone()),
            searchable_text: format!(
                "{} {} {} {}",
                zone.name,
                zone.services.join(" "),
                zone.ports.join(" "),
                zone.rich_rules.join(" ")
            ),
            ownership: Some(zone.ownership.clone()),
            ..Default::default()
        });
    }
    for rule in &data.firewall_direct_rules {
        let id = format!("{}:{}:{}", rule.ipv, rule.chain, rule.priority);
        firewall_items.push(ContextItem {
            id,
            title: rule.chain.clone(),
            subtitle: Some(format!("{} {}", rule.ipv, rule.table)),
            detail: Some(rule.args.clone()),
            searchable_text: format!(
                "{} {} {} {} {}",
                rule.ipv, rule.table, rule.chain, rule.priority, rule.args
            ),
            ..Default::default()
        });
    }
    if !firewall_items.is_empty() {
        subsections.push(ContextSubsection {
            id: "firewall".to_string(),
            display_name: Some("Firewall".to_string()),
            items: firewall_items,
        });
    }

    // 3. Routes & Rules subsection (static routes + ip routes + ip rules)
    let mut routes_rules_items = Vec::new();
    for sr in &data.static_routes {
        routes_rules_items.push(ContextItem {
            id: sr.path.clone(),
            title: sr.name.clone(),
            subtitle: Some(sr.path.clone()),
            detail: None,
            searchable_text: format!("{} {}", sr.path, sr.name),
            ..Default::default()
        });
    }
    for route in &data.ip_routes {
        routes_rules_items.push(ContextItem {
            id: route.clone(),
            title: route.clone(),
            subtitle: Some("ip route".to_string()),
            detail: None,
            searchable_text: route.clone(),
            ..Default::default()
        });
    }
    for rule in &data.ip_rules {
        routes_rules_items.push(ContextItem {
            id: rule.clone(),
            title: rule.clone(),
            subtitle: Some("ip rule".to_string()),
            detail: None,
            searchable_text: rule.clone(),
            ..Default::default()
        });
    }
    if !routes_rules_items.is_empty() {
        subsections.push(ContextSubsection {
            id: "routes_rules".to_string(),
            display_name: Some("Routes & Rules".to_string()),
            items: routes_rules_items,
        });
    }

    // 4. DNS & Hosts subsection (resolv_provenance + hosts_additions)
    let mut dns_hosts_items = Vec::new();
    if !data.resolv_provenance.is_empty() {
        dns_hosts_items.push(ContextItem {
            id: "resolv_provenance".to_string(),
            title: "DNS resolver".to_string(),
            subtitle: Some(data.resolv_provenance.clone()),
            detail: None,
            searchable_text: data.resolv_provenance.clone(),
            ..Default::default()
        });
    }
    for line in &data.hosts_additions {
        dns_hosts_items.push(ContextItem {
            id: line.clone(),
            title: line.clone(),
            subtitle: Some("hosts".to_string()),
            detail: None,
            searchable_text: line.clone(),
            ..Default::default()
        });
    }
    if !dns_hosts_items.is_empty() {
        subsections.push(ContextSubsection {
            id: "dns_hosts".to_string(),
            display_name: Some("DNS & Hosts".to_string()),
            items: dns_hosts_items,
        });
    }

    // 5. Proxy subsection
    let mut proxy_items = Vec::new();
    for proxy in &data.proxy_env {
        let id = format!("{}:{}", proxy.source, proxy.line);
        proxy_items.push(ContextItem {
            id,
            title: proxy.source.clone(),
            subtitle: Some(proxy.line.clone()),
            detail: None,
            searchable_text: format!("{} {}", proxy.source, proxy.line),
            ..Default::default()
        });
    }
    if !proxy_items.is_empty() {
        subsections.push(ContextSubsection {
            id: "proxy".to_string(),
            display_name: Some("Proxy".to_string()),
            items: proxy_items,
        });
    }

    let ifcfg_note = if data.has_ifcfg {
        Some(IFCFG_DEPRECATION_NOTE.to_string())
    } else {
        None
    };

    ReferenceSection {
        id: "network".to_string(),
        display_name: Some("Network".to_string()),
        items: Vec::new(),
        subsections,
        empty_reason: None,
        has_ifcfg: data.has_ifcfg,
        ifcfg_note,
    }
}

// -- Storage ---------------------------------------------------------------

/// The Mount points section (`storage`): one subsection per source, in
/// a fixed order, `fstab`, `mounted`, `lvm`, then `credentials` only when
/// it has rows. The three mount groups are sent even when one is empty,
/// so the UI can say so under its heading; when every source is empty no
/// subsection is sent and `with_empty_reason` says which emptiness it
/// is. The subsections carry no `display_name`: their names are keys the
/// UI catalog resolves (`<section id>.<subsection id>`). The `/var` rows
/// are a section of their own, `web_var_section`.
pub fn web_storage_section(data: &RefStorage) -> ReferenceSection {
    let mut ids = MountRowIds::default();

    let fstab: Vec<ContextItem> = data
        .fstab_entries
        .iter()
        .map(|entry| {
            let detail = if let Some(reason) = &entry.attention_reason {
                format!("{} [{}]", entry.options, reason)
            } else {
                entry.options.clone()
            };
            ContextItem {
                id: ids.next("fstab", &[&entry.mount_point]),
                title: entry.mount_point.clone(),
                subtitle: Some(format!("{} ({})", entry.device, entry.fstype)),
                detail: Some(detail),
                searchable_text: format!(
                    "{} {} {} {}",
                    entry.device, entry.mount_point, entry.fstype, entry.options
                ),
                ..Default::default()
            }
        })
        .collect();

    let mounted: Vec<ContextItem> = data
        .mount_points
        .iter()
        .map(|mp| ContextItem {
            id: ids.next("mount", &[&mp.target]),
            title: mp.target.clone(),
            subtitle: Some(format!("{} ({})", mp.source, mp.fstype)),
            detail: Some(mp.options.clone()),
            searchable_text: format!("{} {} {}", mp.target, mp.source, mp.fstype),
            ..Default::default()
        })
        .collect();

    let lvm: Vec<ContextItem> = data
        .lvm_volumes
        .iter()
        .map(|lv| ContextItem {
            id: ids.next("lvm", &[&lv.vg_name, &lv.lv_name]),
            title: lv.lv_name.clone(),
            subtitle: Some(format!("VG: {}, size: {}", lv.vg_name, lv.lv_size)),
            detail: None,
            searchable_text: format!("{} {} {}", lv.lv_name, lv.vg_name, lv.lv_size),
            ..Default::default()
        })
        .collect();

    let credentials: Vec<ContextItem> = data
        .credential_refs
        .iter()
        .map(|cr| ContextItem {
            id: ids.next("cred", &[&cr.mount_point, &cr.credential_path]),
            title: cr.credential_path.clone(),
            subtitle: Some(format!("mount: {}", cr.mount_point)),
            detail: Some(cr.source.clone()),
            searchable_text: format!("{} {} {}", cr.credential_path, cr.mount_point, cr.source),
            ..Default::default()
        })
        .collect();

    let group = |id: &str, items: Vec<ContextItem>| ContextSubsection {
        id: id.to_string(),
        display_name: None,
        items,
    };
    let mut subsections = Vec::new();
    let any_rows =
        !(fstab.is_empty() && mounted.is_empty() && lvm.is_empty() && credentials.is_empty());
    if any_rows {
        subsections.push(group("fstab", fstab));
        subsections.push(group("mounted", mounted));
        subsections.push(group("lvm", lvm));
        if !credentials.is_empty() {
            subsections.push(group("credentials", credentials));
        }
    }

    ReferenceSection {
        subsections,
        ..crate::web_types::reference_section("storage", "Storage", Vec::new())
    }
}

/// The `/var` directories section: the rows `var_directory_rows` builds,
/// as top-level items. It carries no `display_name`: its name is the key
/// `var_directories`, which the UI catalog resolves.
pub fn web_var_section(data: &RefStorage) -> ReferenceSection {
    ReferenceSection {
        display_name: None,
        ..crate::web_types::reference_section(
            VAR_DIRECTORIES_SECTION_ID,
            "",
            var_directory_rows(&data.var_directories),
        )
    }
}

/// Section id of the `/var` directories section.
const VAR_DIRECTORIES_SECTION_ID: &str = "var_directories";

/// Ids of the mount rows (storage mounts spec § 11.3): the JSON encoding
/// of `[source, identity fields..., n]`, where `n` counts the earlier
/// rows of the same source with equal identity fields. JSON keeps the
/// field boundaries unambiguous where a separator would not, and `n` is
/// always present, so two swap lines with mount point `none`, or two
/// byte-identical fstab lines, get ids of their own, and no id changes
/// when a duplicate appears elsewhere in the list. The ids depend only on
/// the snapshot's order, so every build of a session gives the same ones.
#[derive(Default)]
struct MountRowIds {
    seen: HashMap<Vec<String>, usize>,
}

impl MountRowIds {
    fn next(&mut self, source: &str, fields: &[&str]) -> String {
        let key: Vec<String> = std::iter::once(source)
            .chain(fields.iter().copied())
            .map(str::to_string)
            .collect();
        let count = self.seen.entry(key.clone()).or_insert(0);
        let n = *count;
        *count += 1;
        let mut parts: Vec<serde_json::Value> =
            key.into_iter().map(serde_json::Value::String).collect();
        parts.push(n.into());
        serde_json::Value::Array(parts).to_string()
    }
}

/// Id of the collapsed `/var` summary row (§ 6.6).
pub const VAR_SUMMARY_ID: &str = "var_directories";

/// Ownership a carried directory has to depart from to earn a row of
/// its own (§ 6.6); anything else collapses into the summary.
const DEFAULT_VAR_DIR_MODE: u16 = 0o755;
/// The uid and gid of `root`, the default `/var` directory owner.
const ROOT_ID: u32 = 0;

/// Rationale on a `Provision` directory nothing on the host declares.
/// `Provision { lost: Some(_) }` names the creator it lost instead.
///
/// The directory exists on the host, so something made it. What is
/// absent is a declarative creator, and saying "no creator" instead
/// reads to an admin as a tool error.
const NO_DECLARED_CREATOR_RATIONALE: &str = "nothing on the host declares this directory: no tmpfiles.d entry, unit directive, \
     or package owns it. This export provisions it.";

/// State text on a `Provision` row whose ownership the scan could not
/// read. The export writes a create-only tmpfiles.d line for it
/// (`d <path> :0700 :root :root -`), which makes it `0700 root:root`
/// when missing and leaves an existing directory's owner and mode.
const CREATE_ONLY_STATE: &str =
    "ownership not recorded: a create-only tmpfiles.d line makes it 0700 root:root when missing";

/// State text on an `Unresolved` row. The advisory badge reads
/// "Unbacked /var directory", which is a stronger claim than this
/// outcome supports, so the row says what is actually known.
const UNCONFIRMED_STATE: &str = "backing unconfirmed";

/// What the summary's third column says when the scan recorded no
/// mode, owner, or group. Not tmpfiles.d's `-`, which means "leave the
/// default" in the Containerfile the same operator is reading.
const OWNERSHIP_NOT_RECORDED: &str = "ownership not recorded";

/// The `/var` rows of the Storage section (§ 6.6): one collapsed
/// summary over every directory, one advisory row per directory the
/// export must provision or cannot place, and an inventory row for a
/// carried directory whose ownership or mode departs from the default.
///
/// The rows follow `EffectiveBacking`, not the collected verdict: a
/// creator the export drops is not a backing, however the source host
/// made the directory (§ 3.4). A directory `migrated-var.conf` leaves
/// out gets no row of its own and is counted apart: the export makes no
/// claim about it.
fn var_directory_rows(dirs: &[RefVarDirectory]) -> Vec<ContextItem> {
    if dirs.is_empty() {
        return Vec::new();
    }

    let mut advisory_rows = Vec::new();
    let mut inventory_rows = Vec::new();
    let mut attention_lines = Vec::new();
    let mut not_provisioned_lines = Vec::new();
    let mut carried_lines = Vec::new();
    let mut provisioned = 0usize;
    let mut unconfirmed = 0usize;

    for vd in dirs {
        let line = summary_line(vd);
        match &vd.outcome {
            RefVarOutcome::NotProvisioned => not_provisioned_lines.push(line),
            RefVarOutcome::Export(EffectiveBacking::Carried) => {
                carried_lines.push(line);
                if departs_from_default_ownership(vd) {
                    inventory_rows.push(ContextItem {
                        id: vd.path.clone(),
                        title: vd.path.clone(),
                        subtitle: None,
                        detail: ownership_detail(vd),
                        searchable_text: match ownership_detail(vd) {
                            Some(d) => format!("{} {}", vd.path, d),
                            None => vd.path.clone(),
                        },
                        ..Default::default()
                    });
                }
            }
            RefVarOutcome::Export(EffectiveBacking::Provision { lost }) => {
                attention_lines.push(line);
                provisioned += 1;
                let rationale = match lost {
                    Some(creator) => format!(
                        "created on the host by {creator}, which this export does not carry"
                    ),
                    None => NO_DECLARED_CREATOR_RATIONALE.to_string(),
                };
                // No mode recorded: the export's line is create-only, so
                // it sets nothing on a directory that already exists, and
                // the row has to say so.
                let state = ownership_detail(vd)
                    .is_none()
                    .then(|| CREATE_ONLY_STATE.to_string());
                advisory_rows.push(unbacked_var_row(vd, rationale, state));
            }
            RefVarOutcome::Export(EffectiveBacking::Unresolved { creator, reason }) => {
                attention_lines.push(line);
                unconfirmed += 1;
                let rationale = format!(
                    "created on the host by {creator}; this export cannot tell whether the \
                     base image carries it ({})",
                    reason.reason_text()
                );
                advisory_rows.push(unbacked_var_row(
                    vd,
                    rationale,
                    Some(UNCONFIRMED_STATE.to_string()),
                ));
            }
        }
    }

    // `Provision` and `Unresolved` are counted apart. One says the
    // export makes the directory; the other says the export does not
    // know whether anything will. Calling both "unbacked" asserts of
    // the second exactly what its own rationale says is unknown. A
    // directory left out is neither, and not backed either.
    let counts: Vec<String> = [
        (provisioned, "unbacked"),
        (unconfirmed, "unconfirmed"),
        (not_provisioned_lines.len(), "not provisioned"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, word)| format!("{count} {word}"))
    .collect();
    let state_text = if counts.is_empty() {
        "all backed by tmpfiles.d, unit directives, or package ownership".to_string()
    } else {
        counts.join(", ")
    };
    // The directories needing attention list first: they are what the
    // reader opened the summary for (§ 6.6).
    attention_lines.extend(not_provisioned_lines);
    attention_lines.extend(carried_lines);

    let mut rows = vec![ContextItem {
        id: VAR_SUMMARY_ID.to_string(),
        title: format!("{} /var directories", dirs.len()),
        subtitle: Some(state_text),
        detail: Some(attention_lines.join("\n")),
        searchable_text: format!("/var directories {}", attention_lines.join(" ")),
        ..Default::default()
    }];
    rows.append(&mut advisory_rows);
    rows.append(&mut inventory_rows);
    rows
}

/// One line of the summary's directory list:
/// `<path>  <mode> <owner>:<group>  <creator>  <outcome>` (§ 6.6).
///
/// The fourth column is the point. § 6.6 wrote this list for backed
/// directories only, and once the unbacked ones join it the creator
/// column alone reads as the explanation of the summary's count, which
/// it is not: the count comes from the outcome and the creator is a
/// fact about the host.
fn summary_line(vd: &RefVarDirectory) -> String {
    let ownership = ownership_detail(vd).unwrap_or_else(|| OWNERSHIP_NOT_RECORDED.to_string());
    format!(
        "{}  {}  {}  {}",
        vd.path,
        ownership,
        host_creator(vd),
        export_outcome(vd)
    )
}

/// What made the directory on the source host, named so the operator
/// can act on it: the answer to "which fragment do I keep including".
fn host_creator(vd: &RefVarDirectory) -> String {
    match &vd.source {
        Some(VarDirBacking::Tmpfiles { conf, .. }) => format!("tmpfiles.d ({conf})"),
        Some(VarDirBacking::StateDirectory { declared_by }) => {
            format!("StateDirectory= ({})", declaring_unit_label(declared_by))
        }
        Some(VarDirBacking::CacheDirectory { declared_by }) => {
            format!("CacheDirectory= ({})", declaring_unit_label(declared_by))
        }
        Some(VarDirBacking::LogsDirectory { declared_by }) => {
            format!("LogsDirectory= ({})", declaring_unit_label(declared_by))
        }
        Some(VarDirBacking::RpmOwned { package }) => format!("package-owned ({package})"),
        // Not "unbacked": that word names an outcome, and this column
        // names a mechanism. The two do not denote the same set.
        Some(VarDirBacking::Unbacked) | None => "nothing declares it".to_string(),
    }
}

/// What the export does about that creator (§ 3.4), which is where the
/// summary's count comes from.
///
/// Each value leads with the word the summary counts it under, so the
/// reader can match a row to the count above it: `backed`, `unbacked`,
/// `unconfirmed`, or `not provisioned`. Leading with the consequence
/// instead left the `Provision` row reading reassuringly ("provisioned
/// by this export") under a count that reads as a problem ("1
/// unbacked"), with no shared token to connect them.
fn export_outcome(vd: &RefVarDirectory) -> &'static str {
    match &vd.outcome {
        RefVarOutcome::Export(EffectiveBacking::Carried) => {
            "backed: creator carried by this export"
        }
        RefVarOutcome::Export(EffectiveBacking::Provision { .. }) => {
            "unbacked: provisioned by this export"
        }
        RefVarOutcome::Export(EffectiveBacking::Unresolved { .. }) => "backing unconfirmed",
        RefVarOutcome::NotProvisioned => {
            "not provisioned: this export writes no rule for caches, dnf state, \
             or paths the build deletes"
        }
    }
}

/// `<mode> <owner>:<group>` with each name as `stat` prints it (`UNKNOWN`
/// for an id the host has no name for), or `None` when the scan could
/// not read the directory.
fn ownership_detail(vd: &RefVarDirectory) -> Option<String> {
    match &vd.ownership {
        Ownership::Recorded { owner, group, mode } => Some(format!(
            "{mode} {}:{}",
            owner.stat_name(),
            group.stat_name()
        )),
        Ownership::Unknown { .. } => None,
    }
}

/// Whether a carried directory's ownership or mode is worth a row of
/// its own: the image will not reproduce it from the default (§ 6.6).
/// Owner and group are compared by id, so an id the host has no name for
/// departs like any other non-root owner.
fn departs_from_default_ownership(vd: &RefVarDirectory) -> bool {
    match &vd.ownership {
        Ownership::Recorded { owner, group, mode } => {
            mode.bits() != DEFAULT_VAR_DIR_MODE || owner.id() != ROOT_ID || group.id() != ROOT_ID
        }
        Ownership::Unknown { .. } => false,
    }
}

/// An advisory row for a directory the export cannot report as backed.
fn unbacked_var_row(vd: &RefVarDirectory, rationale: String, state: Option<String>) -> ContextItem {
    ContextItem {
        id: vd.path.clone(),
        title: vd.path.clone(),
        subtitle: state,
        detail: ownership_detail(vd),
        searchable_text: format!("{} {}", vd.path, rationale),
        advisory: Some(ContextAdvisory {
            advisory_type: AdvisoryType::UnbackedVarDir,
            rationale,
        }),
        ..Default::default()
    }
}

// -- Generic sections (scheduled_tasks, non_rpm_software, selinux) ---------

/// A row's id in the web response. A scheduled row's id is its kind and
/// its source (`cron:<path>`, `timer:<path>`, `timer-instance:<pair>`,
/// `at:<file>`, `generated:<index>:<name>`): the kind ends at the first
/// `:` and holds none itself, so rows of two kinds never share an id, and
/// within a kind the source is unique. A timer recorded without a path is
/// identified by its name. An instance timer described from its template's
/// file records that file as its `path`, which the template's own row and
/// every other instance share, so it is `timer-instance:` and the
/// JSON-encoded `[path, name]`, which no two descriptions share and which
/// no separator could make ambiguous. Every other row keeps the
/// projection's id.
fn generic_row_id(item: &GenericRefItem) -> String {
    match &item.scheduled {
        None => item.id.clone(),
        Some(ScheduledSource::CronJob { path }) => format!("cron:{path}"),
        Some(ScheduledSource::Timer { path, name }) if path.is_empty() => format!("timer:{name}"),
        Some(ScheduledSource::Timer { path, name }) if describes_own_file(path, name) => {
            format!("timer:{path}")
        }
        Some(ScheduledSource::Timer { path, name }) => {
            format!("timer-instance:{}", serde_json::json!([path, name]))
        }
        Some(ScheduledSource::AtJob { file }) => format!("at:{file}"),
        Some(ScheduledSource::GeneratedTimer { index, name }) => {
            format!("generated:{index}:{name}")
        }
    }
}

/// Whether the timer `name` was read from its own file at `path`: the
/// file is `<name>.timer`, or `name` itself when a snapshot records the
/// suffix.
fn describes_own_file(path: &str, name: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    file == name || file.strip_suffix(".timer") == Some(name)
}

/// The generated-timer name a scheduled row describes, which its decision
/// and any declined request are keyed by. `None` on every other row.
fn generated_timer_name(item: &GenericRefItem) -> Option<String> {
    match &item.scheduled {
        Some(ScheduledSource::GeneratedTimer { name, .. }) => Some(name.clone()),
        _ => None,
    }
}

pub fn web_generic_section(
    id: &str,
    display_name: &str,
    items: &[GenericRefItem],
) -> ReferenceSection {
    let context_items: Vec<ContextItem> = items
        .iter()
        .map(|item| ContextItem {
            id: generic_row_id(item),
            title: item.key.clone(),
            subtitle: item.summary.clone(),
            detail: item.content.clone(),
            searchable_text: {
                let mut search = item.key.clone();
                if let Some(s) = &item.summary {
                    search.push(' ');
                    search.push_str(s);
                }
                if let Some(c) = &item.content {
                    search.push(' ');
                    search.push_str(c);
                }
                if !item.tags.is_empty() {
                    search.push(' ');
                    search.push_str(&item.tags.join(" "));
                }
                search
            },
            unit_link: item
                .unit_link
                .as_ref()
                .map(|link| crate::web_types::ContextUnitLink {
                    unit: link.unit.clone(),
                    unit_row: link.unit_row,
                }),
            generated_timer: generated_timer_name(item),
            ..Default::default()
        })
        .collect();
    crate::web_types::reference_section(id, display_name, context_items)
}

// -- Orchestrator ----------------------------------------------------------

/// Build all 9 reference sections in canonical order: units, containers,
/// network, storage, var_directories, scheduled_tasks, non_rpm_software,
/// kernel_boot, selinux. `/api/snapshot/sections` sends them in this order.
pub fn build_web_sections(ref_proj: &ReferenceProjection) -> Vec<ReferenceSection> {
    let collected = &ref_proj.collected;
    vec![
        with_empty_reason(web_services_section(&ref_proj.services), collected.services),
        with_empty_reason(
            web_containers_section(&ref_proj.containers),
            collected.containers,
        ),
        with_empty_reason(web_network_section(&ref_proj.network), collected.network),
        with_empty_reason(web_storage_section(&ref_proj.storage), collected.storage),
        with_empty_reason(web_var_section(&ref_proj.storage), collected.storage),
        with_empty_reason(
            web_generic_section(
                "scheduled_tasks",
                "Scheduled Tasks",
                &ref_proj.scheduled_tasks,
            ),
            collected.scheduled_tasks,
        ),
        with_empty_reason(
            web_generic_section(
                "non_rpm_software",
                "Non-RPM Software",
                &ref_proj.non_rpm_software,
            ),
            collected.non_rpm_software,
        ),
        with_empty_reason(
            web_kernel_boot_section(&ref_proj.kernel_boot),
            collected.kernel_boot,
        ),
        with_empty_reason(
            web_generic_section("selinux", "Security & Access Control", &ref_proj.selinux),
            collected.selinux,
        ),
    ]
}

/// An empty section says which of the two emptinesses it is (§ 3.8).
///
/// The distinction is not available from the projection: a section the
/// inspector never collected and one it collected and found nothing in
/// both project to no rows, and only the snapshot separates them.
fn with_empty_reason(mut section: ReferenceSection, collected: bool) -> ReferenceSection {
    if section.items.is_empty() && section.subsections.is_empty() {
        section.empty_reason = Some(
            if collected {
                EMPTY_ZERO_DRIFT
            } else {
                EMPTY_DATA_UNAVAILABLE
            }
            .to_string(),
        );
    }
    section
}

/// The inspector collected the section and it projects to no rows.
const EMPTY_ZERO_DRIFT: &str = "zero_drift";
/// The inspector collected no section at all.
const EMPTY_DATA_UNAVAILABLE: &str = "data_unavailable";

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::{Disposition, ReportAdvisory};

    mod var_directory_rows {
        use super::*;
        use inspectah_refine::projection::RefVarDirectory;

        fn storage_with(dirs: Vec<RefVarDirectory>) -> RefStorage {
            RefStorage {
                fstab_entries: Vec::new(),
                mount_points: Vec::new(),
                lvm_volumes: Vec::new(),
                var_directories: dirs,
                credential_refs: Vec::new(),
                unbacked_var_paths: Vec::new(),
            }
        }

        /// A carried directory with `owner` (name and id) as owner and
        /// group and `mode`, or `Unknown` when `None`.
        fn carried(path: &str, recorded: Option<(u16, &str, u32)>) -> RefVarDirectory {
            use inspectah_core::accounts::account_ref;
            use inspectah_core::types::ownership::Mode;
            let ownership = match recorded {
                Some((mode, name, id)) => Ownership::Recorded {
                    owner: account_ref(id, Some(name.into())),
                    group: account_ref(id, Some(name.into())),
                    mode: Mode::new(mode).expect("valid mode"),
                },
                None => Ownership::Unknown {
                    reason: "not read".into(),
                },
            };
            RefVarDirectory {
                path: path.into(),
                ownership,
                source: Some(VarDirBacking::RpmOwned {
                    package: "appone".into(),
                }),
                outcome: RefVarOutcome::Export(EffectiveBacking::Carried),
            }
        }

        /// A carried directory whose ownership departs from the default
        /// keeps a row of its own, carrying ownership and mode and
        /// nothing else. The row used to lead with a size estimate and
        /// a recommendation that the collector never filled, so the
        /// subtitle read `~` and the detail read ` (0755 root:root)`.
        #[test]
        fn a_non_default_directory_shows_only_ownership() {
            let section = web_var_section(&storage_with(vec![carried(
                "/var/lib/appone/cache",
                Some((0o750, "appone", 1001)),
            )]));
            let item = section
                .items
                .iter()
                .find(|i| i.id == "/var/lib/appone/cache")
                .expect("the directory should produce a row");
            assert_eq!(item.subtitle, None);
            assert_eq!(item.detail.as_deref(), Some("0750 appone:appone"));
            assert_eq!(
                item.searchable_text,
                "/var/lib/appone/cache 0750 appone:appone"
            );
        }

        /// A carried directory the image reproduces from the default
        /// has nothing to say on its own and collapses into the summary
        /// (§ 6.6). The row that used to exist for it is gone.
        #[test]
        fn a_default_directory_collapses_into_the_summary() {
            let section = web_var_section(&storage_with(vec![
                carried("/var/lib/missing", None),
                carried("/var/log/plain", Some((0o755, "root", 0))),
            ]));
            assert!(
                !section
                    .items
                    .iter()
                    .any(|i| i.id == "/var/lib/missing" || i.id == "/var/log/plain"),
                "neither directory earns a row: {:?}",
                section.items.iter().map(|i| &i.id).collect::<Vec<_>>()
            );
            let summary = section
                .items
                .iter()
                .find(|i| i.id == VAR_SUMMARY_ID)
                .expect("the summary row");
            assert_eq!(summary.title, "2 /var directories");
            assert_eq!(
                summary.detail.as_deref(),
                Some(
                    "/var/lib/missing  ownership not recorded  \
                     package-owned (appone)  backed: creator carried by this export\n\
                     /var/log/plain  0755 root:root  package-owned (appone)  \
                     backed: creator carried by this export"
                )
            );
        }

        /// A carried `0755` directory owned by an id the host has no name
        /// for, as the storage collector records it from `stat`, keeps its
        /// own row: the owner departs from root by id, and the row prints
        /// the names as `stat` did, `UNKNOWN`.
        #[test]
        fn a_carried_directory_with_an_orphan_owner_keeps_its_row() {
            use inspectah_collect::executor::mock::MockExecutor;
            use inspectah_collect::inspectors::storage::StorageInspector;
            use inspectah_core::machine_state::ScreenedExecutor;
            use inspectah_core::traits::executor::ExecResult;
            use inspectah_core::traits::inspector::{InspectionContext, Inspector, InspectorError};
            use inspectah_core::traits::progress::NullProgress;
            use inspectah_core::types::completeness::SectionData;
            use inspectah_core::types::rpm::RpmSection;
            use inspectah_core::types::system::SourceSystem;

            const DIR: &str = "/var/lib/orphan";
            let ok = |stdout: &str| ExecResult {
                stdout: stdout.into(),
                exit_code: 0,
                ..Default::default()
            };
            let exec = MockExecutor::new()
                .with_file("/etc/fstab", "")
                .with_command("findmnt --json", ok(r#"{"filesystems": []}"#))
                .with_command(
                    "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
                    ok(&format!("{DIR}\n")),
                )
                .with_command(
                    &format!("stat -c %04a %u %g %U %G {DIR}"),
                    ok("0755 5000 5000 UNKNOWN UNKNOWN\n"),
                )
                .with_command_prefix("rpm --query --all ", ok(&format!("0 {DIR}\n")))
                .with_command_prefix(&format!("rpm --query --file {DIR} "), ok("orphanpkg\n"));
            let source = SourceSystem::PackageBased {
                os_release: Default::default(),
            };
            let ctx = InspectionContext {
                source_system: &source,
                executor: &ScreenedExecutor::new(&exec),
                rpm_state: None,
                baseline_data: None,
                accounts: &inspectah_core::accounts::HostAccounts::empty(),
                ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
            };
            let output = match StorageInspector::new().inspect(&ctx, &NullProgress) {
                Ok(output) => output,
                Err(InspectorError::Degraded { partial, .. }) => *partial,
                Err(e) => panic!("storage inspector failed: {e}"),
            };
            let SectionData::Storage(storage) = output.section else {
                panic!("expected the storage section");
            };
            let mut snap = InspectionSnapshot::new();
            snap.storage = Some(storage);
            // The base image carries the package that creates the directory.
            snap.rpm = Some(RpmSection {
                baseline_package_names: Some(vec!["orphanpkg".into()]),
                ..Default::default()
            });

            let section = web_var_section(&inspectah_refine::projection::project_ref_storage(
                &snap,
                &Default::default(),
            ));
            let item = section
                .items
                .iter()
                .find(|i| i.id == DIR)
                .unwrap_or_else(|| {
                    panic!("the directory should keep its row: {:?}", section.items)
                });
            assert_eq!(item.detail.as_deref(), Some("0755 UNKNOWN:UNKNOWN"));
        }
    }

    /// Storage split into mount points and `/var` directories (storage
    /// mounts spec § 3, § 5 and § 11.3).
    mod storage_sections {
        use super::*;
        use inspectah_core::types::ownership::Ownership as CoreOwnership;
        use inspectah_core::types::storage::{
            CredentialRef, FstabEntry, LvmVolume, MountPoint, StorageSection, VarDirectory,
        };
        use inspectah_refine::projection::project_reference;

        fn fstab(device: &str, mount_point: &str, fstype: &str) -> FstabEntry {
            FstabEntry {
                device: device.into(),
                mount_point: mount_point.into(),
                fstype: fstype.into(),
                options: "defaults".into(),
                ..Default::default()
            }
        }

        fn mounted(target: &str) -> MountPoint {
            MountPoint {
                target: target.into(),
                source: "/dev/vda1".into(),
                fstype: "xfs".into(),
                options: "rw".into(),
            }
        }

        fn var_dir(path: &str) -> VarDirectory {
            VarDirectory {
                path: path.into(),
                backing: None,
                ownership: CoreOwnership::Unknown {
                    reason: "not read".into(),
                },
            }
        }

        fn credential(mount_point: &str, path: &str) -> CredentialRef {
            CredentialRef {
                mount_point: mount_point.into(),
                credential_path: path.into(),
                source: "fstab".into(),
            }
        }

        /// The Storage and `/var` sections `build_web_sections` sends for
        /// a snapshot whose storage section is `storage`.
        fn sections_for(storage: Option<StorageSection>) -> (ReferenceSection, ReferenceSection) {
            let mut snap = InspectionSnapshot::new();
            snap.storage = storage;
            let sections = build_web_sections(&project_reference(&snap, &Default::default()));
            let find = |id: &str| {
                sections
                    .iter()
                    .find(|s| s.id == id)
                    .unwrap_or_else(|| panic!("section {id} is sent"))
                    .clone()
            };
            (find("storage"), find("var_directories"))
        }

        fn subsection_ids(section: &ReferenceSection) -> Vec<&str> {
            section.subsections.iter().map(|s| s.id.as_str()).collect()
        }

        fn subsection<'a>(section: &'a ReferenceSection, id: &str) -> &'a ContextSubsection {
            section
                .subsections
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("subsection {id} is sent"))
        }

        fn all_ids(section: &ReferenceSection) -> Vec<String> {
            section
                .items
                .iter()
                .chain(section.subsections.iter().flat_map(|s| s.items.iter()))
                .map(|i| i.id.clone())
                .collect()
        }

        #[test]
        fn mounts_are_grouped_by_source_and_var_rows_have_their_own_section() {
            let (storage, var) = sections_for(Some(StorageSection {
                fstab_entries: vec![fstab("/dev/vda1", "/", "xfs")],
                mount_points: vec![mounted("/")],
                lvm_info: vec![LvmVolume {
                    lv_name: "root".into(),
                    vg_name: "rhel".into(),
                    lv_size: "70.00g".into(),
                }],
                var_directories: vec![var_dir("/var/lib/appone")],
                credential_refs: vec![credential("/mnt/share", "/etc/myapp/cifs.creds")],
                ..Default::default()
            }));
            assert_eq!(
                subsection_ids(&storage),
                ["fstab", "mounted", "lvm", "credentials"]
            );
            assert!(storage.items.is_empty(), "no top-level mount rows");
            assert!(
                storage.subsections.iter().all(|s| s.display_name.is_none()),
                "group names are catalog keys"
            );
            assert_eq!(storage.display_name.as_deref(), Some("Storage"));
            assert_eq!(storage.empty_reason, None);

            assert_eq!(var.display_name, None, "the name is a catalog key");
            assert!(var.subsections.is_empty());
            assert_eq!(var.empty_reason, None);
            assert!(
                var.items.iter().any(|i| i.id == VAR_SUMMARY_ID),
                "the /var summary row moves with the /var rows"
            );
            assert!(
                !all_ids(&storage).iter().any(|id| id == VAR_SUMMARY_ID),
                "no /var row stays in Storage"
            );
        }

        #[test]
        fn credentials_group_is_sent_only_when_it_has_rows() {
            let (storage, _) = sections_for(Some(StorageSection {
                fstab_entries: vec![fstab("/dev/vda1", "/", "xfs")],
                ..Default::default()
            }));
            assert_eq!(subsection_ids(&storage), ["fstab", "mounted", "lvm"]);
            assert!(subsection(&storage, "mounted").items.is_empty());
            assert!(subsection(&storage, "lvm").items.is_empty());
        }

        #[test]
        fn storage_absent_leaves_both_sections_without_data() {
            let (storage, var) = sections_for(None);
            assert!(storage.subsections.is_empty());
            assert_eq!(
                storage.empty_reason.as_deref(),
                Some(EMPTY_DATA_UNAVAILABLE)
            );
            assert_eq!(var.empty_reason.as_deref(), Some(EMPTY_DATA_UNAVAILABLE));
        }

        #[test]
        fn storage_present_and_empty_is_zero_drift_in_both() {
            let (storage, var) = sections_for(Some(StorageSection::default()));
            assert!(storage.subsections.is_empty());
            assert_eq!(storage.empty_reason.as_deref(), Some(EMPTY_ZERO_DRIFT));
            assert_eq!(var.empty_reason.as_deref(), Some(EMPTY_ZERO_DRIFT));
        }

        #[test]
        fn var_only_leaves_mount_points_zero_drift() {
            let (storage, var) = sections_for(Some(StorageSection {
                var_directories: vec![var_dir("/var/lib/appone")],
                ..Default::default()
            }));
            assert_eq!(storage.empty_reason.as_deref(), Some(EMPTY_ZERO_DRIFT));
            assert!(storage.subsections.is_empty());
            assert_eq!(var.empty_reason, None);
            assert!(!var.items.is_empty());
        }

        #[test]
        fn credentials_only_sends_the_empty_mount_groups_and_the_credentials() {
            let (storage, var) = sections_for(Some(StorageSection {
                credential_refs: vec![credential("/mnt/share", "/etc/myapp/cifs.creds")],
                ..Default::default()
            }));
            assert_eq!(
                subsection_ids(&storage),
                ["fstab", "mounted", "lvm", "credentials"]
            );
            assert!(storage.subsections[..3].iter().all(|s| s.items.is_empty()));
            assert_eq!(storage.empty_reason, None);
            assert_eq!(var.empty_reason.as_deref(), Some(EMPTY_ZERO_DRIFT));
        }

        /// When `findmnt` fails the collector keeps the fstab rows and the
        /// later probes never run: the live and LVM groups are sent empty,
        /// and `/var` is collected-empty.
        #[test]
        fn findmnt_failure_keeps_fstab_and_sends_the_rest_empty() {
            let (storage, var) = sections_for(Some(StorageSection {
                fstab_entries: vec![fstab("/dev/vda1", "/", "xfs")],
                ..Default::default()
            }));
            assert_eq!(subsection(&storage, "fstab").items.len(), 1);
            assert!(subsection(&storage, "mounted").items.is_empty());
            assert!(subsection(&storage, "lvm").items.is_empty());
            assert_eq!(var.empty_reason.as_deref(), Some(EMPTY_ZERO_DRIFT));
        }

        #[test]
        fn mount_row_ids_are_unique_within_and_across_sources() {
            let snapshot = StorageSection {
                fstab_entries: vec![
                    fstab("/dev/vda1", "/", "xfs"),
                    fstab("/dev/vda2", "none", "swap"),
                    fstab("/dev/vda3", "none", "swap"),
                    fstab("//nas/share", "/mnt/share", "cifs"),
                    fstab("//nas/share", "/mnt/share", "cifs"),
                ],
                mount_points: vec![mounted("/")],
                credential_refs: vec![credential("/a", "/b:/c"), credential("/a:/b", "/c")],
                ..Default::default()
            };
            let (storage, _) = sections_for(Some(snapshot.clone()));
            let ids = all_ids(&storage);
            let mut unique = ids.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(
                unique.len(),
                ids.len(),
                "every mount row id is unique: {ids:?}"
            );

            let fstab_ids: Vec<&str> = subsection(&storage, "fstab")
                .items
                .iter()
                .map(|i| i.id.as_str())
                .collect();
            assert_eq!(
                fstab_ids,
                [
                    r#"["fstab","/",0]"#,
                    r#"["fstab","none",0]"#,
                    r#"["fstab","none",1]"#,
                    r#"["fstab","/mnt/share",0]"#,
                    r#"["fstab","/mnt/share",1]"#,
                ]
            );
            assert_eq!(
                subsection(&storage, "mounted").items[0].id,
                r#"["mount","/",0]"#
            );
            let cred_ids: Vec<&str> = subsection(&storage, "credentials")
                .items
                .iter()
                .map(|i| i.id.as_str())
                .collect();
            assert_eq!(
                cred_ids,
                [r#"["cred","/a","/b:/c",0]"#, r#"["cred","/a:/b","/c",0]"#]
            );

            let (again, _) = sections_for(Some(snapshot));
            assert_eq!(all_ids(&again), ids, "ids are stable across builds");
        }

        #[test]
        fn lvm_row_ids_carry_volume_group_and_name() {
            let lv = |vg: &str, name: &str| LvmVolume {
                lv_name: name.into(),
                vg_name: vg.into(),
                lv_size: "1g".into(),
            };
            let (storage, _) = sections_for(Some(StorageSection {
                lvm_info: vec![lv("rhel", "root"), lv("rhel", "root"), lv("data", "root")],
                ..Default::default()
            }));
            let ids: Vec<&str> = subsection(&storage, "lvm")
                .items
                .iter()
                .map(|i| i.id.as_str())
                .collect();
            assert_eq!(
                ids,
                [
                    r#"["lvm","rhel","root",0]"#,
                    r#"["lvm","rhel","root",1]"#,
                    r#"["lvm","data","root",0]"#,
                ]
            );
        }

        /// Row content is what the flat list built for each source: only
        /// the grouping and the ids change.
        #[test]
        fn row_content_is_unchanged() {
            let (storage, _) = sections_for(Some(StorageSection {
                fstab_entries: vec![fstab("UUID=abc", "/boot", "xfs")],
                credential_refs: vec![credential("/mnt/share", "/etc/myapp/cifs.creds")],
                ..Default::default()
            }));
            let boot = &subsection(&storage, "fstab").items[0];
            assert_eq!(boot.title, "/boot");
            assert_eq!(boot.subtitle.as_deref(), Some("UUID=abc (xfs)"));
            assert_eq!(boot.detail.as_deref(), Some("defaults"));
            assert_eq!(boot.searchable_text, "UUID=abc /boot xfs defaults");
            let cred = &subsection(&storage, "credentials").items[0];
            assert_eq!(cred.title, "/etc/myapp/cifs.creds");
            assert_eq!(cred.subtitle.as_deref(), Some("mount: /mnt/share"));
        }
    }

    mod config_advisory {
        use super::*;
        use inspectah_core::types::AdvisoryType;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
        use inspectah_pipeline::classify::{Triage, TriageBucket, TriageReason, TriageTag};
        use inspectah_refine::types::RefinedConfig;

        const ADVISORY_PATH: &str = "/etc/init.d/legacy-app";
        const RATIONALE: &str = "sysvinit script — port to a systemd unit";
        const SYMLINK_PATH: &str = "/etc/alternatives/java";
        const PLAIN_PATH: &str = "/etc/httpd/conf/httpd.conf";

        fn snapshot_with_advisories() -> InspectionSnapshot {
            let entry = |path: &str, disposition: Disposition| ConfigFileEntry {
                path: path.into(),
                disposition,
                ..Default::default()
            };
            let mut snap = InspectionSnapshot::new();
            snap.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    entry(
                        ADVISORY_PATH,
                        Disposition::Informational {
                            advisory: Some(ReportAdvisory::new(
                                AdvisoryType::Modernization,
                                RATIONALE,
                            )),
                        },
                    ),
                    entry(
                        SYMLINK_PATH,
                        Disposition::Informational {
                            advisory: Some(ReportAdvisory::new(
                                AdvisoryType::CrossTreeSymlink,
                                "symlink crosses into read-only /usr",
                            )),
                        },
                    ),
                    entry(PLAIN_PATH, Disposition::included()),
                ],
            });
            snap
        }

        /// The wire contract has to carry the advisory type and rationale, not
        /// just the fact that the entry is not included — an advisory rendered
        /// as an excluded config file states the opposite of what it means.
        #[test]
        fn view_carries_advisory_type_and_rationale() {
            let session = RefineSession::new(snapshot_with_advisories());
            let json = serde_json::to_value(build_web_view(&session)).expect("serialize");
            let files = json["config_files"].as_array().expect("config_files array");

            let advisory = files
                .iter()
                .find(|f| f["entry"]["path"] == ADVISORY_PATH)
                .expect("the advisory entry reaches the client");
            assert_eq!(advisory["entry"]["disposition"]["kind"], "informational");
            assert_eq!(
                advisory["entry"]["disposition"]["advisory"]["advisory_type"],
                "modernization"
            );
            assert_eq!(
                advisory["entry"]["disposition"]["advisory"]["rationale"],
                RATIONALE
            );

            let symlink = files
                .iter()
                .find(|f| f["entry"]["path"] == SYMLINK_PATH)
                .expect("every advisory variant reaches the client");
            assert_eq!(
                symlink["entry"]["disposition"]["advisory"]["advisory_type"],
                "cross_tree_symlink"
            );

            let plain = files
                .iter()
                .find(|f| f["entry"]["path"] == PLAIN_PATH)
                .expect("actionable entries are unaffected");
            assert_eq!(plain["entry"]["disposition"]["kind"], "decided");
            assert_eq!(plain["entry"]["disposition"]["include"], true);
        }

        #[test]
        fn every_advisory_path_appears_exactly_once() {
            let session = RefineSession::new(snapshot_with_advisories());
            let json = serde_json::to_value(build_web_view(&session)).expect("serialize");
            let files = json["config_files"].as_array().expect("config_files array");
            for path in [ADVISORY_PATH, SYMLINK_PATH] {
                let count = files.iter().filter(|f| f["entry"]["path"] == path).count();
                assert_eq!(count, 1, "{path} must render once, not as two rows");
            }
        }

        /// A session autosaved before the advisory guard shipped can replay a
        /// `SetInclude` on an advisory path — `resume_from` restores the
        /// timeline without per-op validation, and `project_snapshot` then
        /// overwrites the disposition with `Disposition::from_bool`. The
        /// collector's finding is a fact about the host, not a decision the
        /// user is entitled to overwrite, so the original snapshot wins.
        #[test]
        fn stale_projection_does_not_downgrade_an_advisory() {
            let original = snapshot_with_advisories();
            let mut projected: Vec<RefinedConfig> = original
                .config
                .as_ref()
                .unwrap()
                .files
                .iter()
                .map(|entry| RefinedConfig {
                    entry: entry.clone(),
                    triage: TriageTag {
                        triage: Triage::SingleHost(TriageBucket::Investigate),
                        primary_reason: TriageReason::ConfigUnowned,
                        annotations: Vec::new(),
                    },
                    ownership: None,
                })
                .collect();
            // What a replayed stale SetInclude leaves behind.
            projected[0].entry.disposition = Disposition::included();

            restore_config_advisories(&mut projected, &original);

            assert_eq!(
                projected[0].entry.disposition,
                Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(AdvisoryType::Modernization, RATIONALE))
                },
                "a stale op must not turn an advisory into an included file"
            );
            assert_eq!(
                projected[2].entry.disposition,
                Disposition::included(),
                "actionable entries keep whatever the projection decided"
            );
        }
    }

    #[test]
    fn build_web_view_empty_snapshot() {
        let snap = InspectionSnapshot::new();
        let session = RefineSession::new(snap);
        let response = build_web_view(&session);
        let json = serde_json::to_value(&response).expect("serialize");
        assert!(json.get("generation").is_some());
        assert!(json.get("unit_states").is_some());
        assert!(json.get("repo_groups").is_some());
        // package_groups present even with no groups
        let groups = json["package_groups"]
            .as_array()
            .expect("package_groups array");
        assert!(groups.is_empty(), "empty snapshot has no groups");
    }

    #[test]
    fn build_web_view_with_rpm() {
        use inspectah_core::types::rpm::{
            PackageEntry, PackageState, RpmSection, VersionChange, VersionChangeDirection,
        };
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            version_changes: vec![VersionChange {
                name: "curl".into(),
                arch: "x86_64".into(),
                host_version: "8.6.0".into(),
                base_version: "8.5.0".into(),
                host_epoch: "0".into(),
                base_epoch: "0".into(),
                direction: VersionChangeDirection::Upgrade,
            }],
            ..Default::default()
        });
        let session = RefineSession::new(snap);
        let json = serde_json::to_value(build_web_view(&session)).expect("serialize");
        let vc = json["version_changes"].as_array().unwrap();
        assert_eq!(vc.len(), 1);
        assert_eq!(vc[0]["direction"], "upgrade");
    }

    /// Verify `build_web_sections` returns 9 sections with correct ids in
    /// canonical order, `var_directories` right after `storage`.
    #[test]
    fn build_web_sections_returns_9_sections_in_order() {
        use inspectah_refine::projection::project_reference;

        let snap = InspectionSnapshot::new();
        let ref_proj = project_reference(&snap, &Default::default());
        let sections = build_web_sections(&ref_proj);

        assert_eq!(sections.len(), 9, "must return exactly 9 sections");

        let expected_ids = [
            "units",
            "containers",
            "network",
            "storage",
            "var_directories",
            "scheduled_tasks",
            "non_rpm_software",
            "kernel_boot",
            "selinux",
        ];
        let actual_ids: Vec<&str> = sections.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            actual_ids, expected_ids,
            "section ids must match canonical order"
        );
    }

    /// Verify `build_web_sections` returns correct display_name for each section.
    #[test]
    fn build_web_sections_display_names() {
        use inspectah_refine::projection::project_reference;

        let snap = InspectionSnapshot::new();
        let ref_proj = project_reference(&snap, &Default::default());
        let sections = build_web_sections(&ref_proj);

        let expected_names = [
            Some("Services"),
            Some("Containers"),
            Some("Network"),
            Some("Storage"),
            None,
            Some("Scheduled Tasks"),
            Some("Non-RPM Software"),
            Some("Kernel & Boot"),
            Some("Security & Access Control"),
        ];
        let actual_names: Vec<Option<&str>> =
            sections.iter().map(|s| s.display_name.as_deref()).collect();
        assert_eq!(actual_names, expected_names);
    }

    #[test]
    fn build_web_view_with_groups() {
        use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RpmSection};

        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "gcc".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "make".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
            ],
            installed_groups: Some(vec![InstalledGroup {
                name: "Development Tools".into(),
                members: vec!["gcc".into(), "make".into()],
                optional_installed: vec!["valgrind".into()],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }]),
            ..Default::default()
        });
        let session = RefineSession::new(snap);
        let response = build_web_view(&session);
        let json = serde_json::to_value(&response).expect("serialize");

        // Verify group data is populated correctly
        let groups = json["package_groups"].as_array().expect("package_groups");
        assert_eq!(groups.len(), 1, "one group");
        assert_eq!(groups[0]["name"], "Development Tools");
        assert_eq!(groups[0]["member_count"], 2);
        // valgrind is an installed optional member but not an added
        // package, so the export does not install it.
        assert_eq!(groups[0]["optional_spillover_count"], 0);

        // Render state reflects session classification (members excluded by
        // default triage → degraded). The exact state depends on the
        // classifier; we verify it is a valid string.
        let state = groups[0]["render_state"].as_str().unwrap();
        assert!(
            ["renderable", "excluded", "ungrouped", "degraded"].contains(&state),
            "render_state must be one of the known states, got: {}",
            state
        );

        let members = groups[0]["members"].as_array().expect("members");
        assert_eq!(members.len(), 2);
        // Verify member overlap_groups is an array
        assert!(members[0]["overlap_groups"].is_array());
    }

    /// The group row says "N optional still included", so the count is the
    /// optional members the export still installs: an optional member the
    /// operator excluded, or one the scan did not record as added, is not
    /// counted.
    #[test]
    fn optional_spillover_counts_only_included_optional_members() {
        use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RpmSection};
        use inspectah_refine::types::{ItemId, RefinementOp};

        let pkg = |name: &str| PackageEntry {
            name: name.into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            disposition: Disposition::included(),
            source_repo: "appstream".into(),
            ..Default::default()
        };
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![pkg("gcc"), pkg("valgrind"), pkg("strace")],
            installed_groups: Some(vec![InstalledGroup {
                name: "Development Tools".into(),
                members: vec!["gcc".into()],
                optional_installed: vec!["valgrind".into(), "strace".into(), "ltrace".into()],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }]),
            ..Default::default()
        });
        let mut session = RefineSession::new(snap);
        for (name, include) in [("valgrind", true), ("strace", false)] {
            session
                .apply(RefinementOp::SetInclude {
                    item_id: ItemId::Package {
                        name: name.into(),
                        arch: "x86_64".into(),
                    },
                    include,
                    acknowledged: false,
                })
                .unwrap();
        }

        let group = build_web_view(&session)
            .package_groups
            .into_iter()
            .find(|g| g.name == "Development Tools")
            .expect("group present");
        assert_eq!(group.optional_spillover_count, 1);
    }

    #[test]
    fn group_info_includes_in_base_image_and_added_count() {
        use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RpmSection};

        // Build snapshot with packages_added: ["httpd", "mod_ssl"]
        // Build InstalledGroup with members: ["httpd", "mod_ssl", "apr", "apr-util"]
        // (apr and apr-util are installed but from base — not in packages_added)
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "mod_ssl".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    disposition: Disposition::included(),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
            ],
            // apr/apr-util are declared group members that ship with the base
            // image rather than being added by this host: `in_base_image` is
            // computed from this membership, not from absence in
            // `packages_added` (§ 3.7 position 5).
            baseline_suppressed: Some(vec!["apr.x86_64".into(), "apr-util.x86_64".into()]),
            installed_groups: Some(vec![InstalledGroup {
                name: "Web Server".into(),
                members: vec![
                    "httpd".into(),
                    "mod_ssl".into(),
                    "apr".into(),
                    "apr-util".into(),
                ],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }]),
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let response = build_web_view(&session);
        let json = serde_json::to_value(&response).expect("serialize");

        let groups = json["package_groups"].as_array().expect("package_groups");
        assert_eq!(groups.len(), 1);

        // Assert: GroupInfo.added_count == 2
        assert_eq!(groups[0]["added_count"], 2, "added_count should be 2");

        // Assert: GroupInfo.member_count == 4
        assert_eq!(groups[0]["member_count"], 4, "member_count should be 4");

        let members = groups[0]["members"].as_array().expect("members");
        assert_eq!(members.len(), 4);

        // Assert: members sorted new first (httpd, mod_ssl), then base (apr, apr-util)
        assert_eq!(members[0]["name"], "httpd");
        assert_eq!(
            members[0]["in_base_image"], false,
            "httpd should not be in_base_image"
        );

        assert_eq!(members[1]["name"], "mod_ssl");
        assert_eq!(
            members[1]["in_base_image"], false,
            "mod_ssl should not be in_base_image"
        );

        assert_eq!(members[2]["name"], "apr");
        assert_eq!(
            members[2]["in_base_image"], true,
            "apr should be in_base_image"
        );

        assert_eq!(members[3]["name"], "apr-util");
        assert_eq!(
            members[3]["in_base_image"], true,
            "apr-util should be in_base_image"
        );
    }

    /// Builds the § 3.7 host example: "Container Management" declares three
    /// members. `buildah` and `containernetworking-plugins` are present and
    /// non-leaf (empty baseline + empty `leaf_packages` normalizes both to
    /// excluded at construction); `podman` is declared but baseline-suppressed
    /// and absent from `packages_added`.
    fn group_info_for_host_fixture(name: &str) -> GroupInfo {
        use inspectah_core::baseline::BaselineData;
        use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RpmSection};

        let mut snap = InspectionSnapshot::new();
        snap.baseline = Some(BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::HashMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        });
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "buildah".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    // Neither is a leaf: the scan excludes both.
                    disposition: Disposition::decided(
                        false,
                        Some(
                            inspectah_core::defaults::reasons::DefaultReason::InstalledWith {
                                parents: Vec::new(),
                            },
                        ),
                    ),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "containernetworking-plugins".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    // Neither is a leaf: the scan excludes both.
                    disposition: Disposition::decided(
                        false,
                        Some(
                            inspectah_core::defaults::reasons::DefaultReason::InstalledWith {
                                parents: Vec::new(),
                            },
                        ),
                    ),
                    source_repo: "appstream".into(),
                    ..Default::default()
                },
            ],
            leaf_packages: Some(vec![]),
            baseline_suppressed: Some(vec!["podman.x86_64".into()]),
            installed_groups: Some(vec![InstalledGroup {
                name: name.to_string(),
                members: vec![
                    "buildah".into(),
                    "containernetworking-plugins".into(),
                    "podman".into(),
                ],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }]),
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let response = build_web_view(&session);
        response
            .package_groups
            .into_iter()
            .find(|g| g.name == name)
            .expect("group present in view")
    }

    /// `effective_member_count`/`effective_included` exclude `podman` (absent
    /// from `packages_added`); `member_count` still counts all three declared
    /// members, and `podman` reports `in_base_image` via baseline-suppressed
    /// membership rather than absence (§ 3.7).
    #[test]
    fn group_info_reports_declared_and_effective_counts() {
        let gi = group_info_for_host_fixture("Container Management");
        assert_eq!(
            (
                gi.member_count,
                gi.effective_member_count,
                gi.effective_included
            ),
            (3, 2, 0)
        );
        assert!(
            gi.members
                .iter()
                .find(|m| m.name == "podman")
                .unwrap()
                .in_base_image
        );
    }

    /// Discriminates position 5's rule change from the old absence-based
    /// one, and covers finding 1 (dotted canonical ids) in the same fixture.
    ///
    /// `java-1.8.0-openjdk` is absent from `packages_added` but genuinely
    /// baseline-suppressed, recorded as the canonical id
    /// `java-1.8.0-openjdk.x86_64` — a package name containing dots. Parsing
    /// that id by splitting on the FIRST dot (the pre-fix bug) yields
    /// `"java-1"`, which never matches the member name, so `in_base_image`
    /// would wrongly read `false`. Splitting on the LAST dot (arch never
    /// contains one) yields the correct name.
    ///
    /// `orphan-base-pkg` is also absent from `packages_added`, but recorded
    /// in neither `baseline_suppressed` nor `base_image_only`. Under the old
    /// absence-based rule this member would read `in_base_image: true`
    /// (nothing in `packages_added` named it) and not count toward
    /// `added_count`; under § 3.7 position 5 it reads `false` instead, since
    /// no record attests it's actually a base-image package, and it does
    /// count.
    #[test]
    fn in_base_image_reflects_membership_not_absence() {
        use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RpmSection};

        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(RpmSection {
            packages_added: vec![PackageEntry {
                name: "gcc".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                disposition: Disposition::included(),
                source_repo: "appstream".into(),
                ..Default::default()
            }],
            baseline_suppressed: Some(vec!["java-1.8.0-openjdk.x86_64".into()]),
            installed_groups: Some(vec![InstalledGroup {
                name: "Dev Tools".into(),
                members: vec![
                    "gcc".into(),
                    "java-1.8.0-openjdk".into(),
                    "orphan-base-pkg".into(),
                ],
                optional_installed: vec![],
                membership: inspectah_core::types::rpm::GroupMembership::Verified {
                    missing: vec![],
                },
            }]),
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let response = build_web_view(&session);
        let gi = response
            .package_groups
            .into_iter()
            .find(|g| g.name == "Dev Tools")
            .expect("group present in view");

        let member = |name: &str| gi.members.iter().find(|m| m.name == name).unwrap();
        assert!(
            member("java-1.8.0-openjdk").in_base_image,
            "a dotted canonical id must be parsed by its last dot (arch), not its first"
        );
        assert!(
            !member("orphan-base-pkg").in_base_image,
            "absence from packages_added alone must not imply in_base_image \
             without a baseline_suppressed or base_image_only record"
        );
        // added_count = members where !in_base_image: gcc (present, not
        // base-image) and orphan-base-pkg (absent but unrecorded, so it
        // counts as added under the new rule); java-1.8.0-openjdk is
        // base-image and does not count.
        assert_eq!(gi.added_count, 2);
    }

    #[test]
    fn web_network_section_groups_into_subsections() {
        use inspectah_refine::projection::{
            RefFirewallDirectRule, RefFirewallZone, RefNMConnection, RefNetwork, RefProxyEnv,
            RefStaticRoute,
        };

        let data = RefNetwork {
            connections: vec![RefNMConnection {
                name: "eth0".into(),
                conn_type: "ethernet".into(),
                method: "auto".into(),
                path: "/etc/NetworkManager/system-connections/eth0.nmconnection".into(),
            }],
            firewall_zones: vec![RefFirewallZone {
                name: "public".into(),
                path: "/etc/firewalld/zones/public.xml".into(),
                content: "<zone>...</zone>".into(),
                services: vec!["ssh".into()],
                ports: vec!["8080/tcp".into()],
                rich_rules: vec![],
                ownership: None,
            }],
            firewall_direct_rules: vec![RefFirewallDirectRule {
                ipv: "ipv4".into(),
                table: "filter".into(),
                chain: "INPUT".into(),
                priority: "0".into(),
                args: "-p tcp --dport 443 -j ACCEPT".into(),
            }],
            static_routes: vec![RefStaticRoute {
                path: "/etc/sysconfig/network-scripts/route-eth0".into(),
                name: "route-eth0".into(),
            }],
            ip_routes: vec!["10.0.0.0/8 via 10.0.0.1".into()],
            ip_rules: vec!["from 10.0.0.0/8 lookup 100".into()],
            resolv_provenance: "NetworkManager".into(),
            hosts_additions: vec!["10.0.0.5 db.local".into()],
            proxy_env: vec![RefProxyEnv {
                source: "/etc/environment".into(),
                line: "http_proxy=http://proxy:3128".into(),
            }],
            has_ifcfg: false,
        };
        let section = web_network_section(&data);
        assert!(section.items.is_empty(), "top-level items must be empty");
        assert_eq!(section.subsections.len(), 5);

        assert_eq!(section.subsections[0].id, "connections");
        assert_eq!(
            section.subsections[0].display_name.as_deref(),
            Some("Connections")
        );
        assert_eq!(section.subsections[0].items.len(), 1);
        assert_eq!(section.subsections[0].items[0].title, "eth0");
        assert!(
            section.subsections[0].items[0]
                .subtitle
                .as_deref()
                .unwrap()
                .contains("ethernet")
        );

        assert_eq!(section.subsections[1].id, "firewall");
        assert_eq!(section.subsections[1].items.len(), 2);
        assert!(section.subsections[1].items[0].detail.is_some());
        // A zone row the scan recorded nothing for sends `null`, so the UI
        // can say "ownership not recorded"; a direct rule is not a carried
        // file and sends no key.
        let zone = serde_json::to_value(&section.subsections[1].items[0]).expect("zone json");
        assert_eq!(zone.get("ownership"), Some(&serde_json::Value::Null));
        let rule = serde_json::to_value(&section.subsections[1].items[1]).expect("rule json");
        assert_eq!(rule.get("ownership"), None);

        assert_eq!(section.subsections[2].id, "routes_rules");
        assert_eq!(
            section.subsections[2].display_name.as_deref(),
            Some("Routes & Rules")
        );
        assert_eq!(section.subsections[2].items.len(), 3);
        assert!(
            section.subsections[2]
                .items
                .iter()
                .any(|i| i.subtitle.as_deref() == Some("ip route"))
        );

        assert_eq!(section.subsections[3].id, "dns_hosts");
        assert_eq!(section.subsections[3].items.len(), 2);

        assert_eq!(section.subsections[4].id, "proxy");
        assert_eq!(section.subsections[4].items.len(), 1);
    }

    #[test]
    fn build_web_view_includes_language_packages() {
        use inspectah_core::types::nonrpm::{LanguagePackage, NonRpmItem, NonRpmSoftwareSection};

        let mut snap = InspectionSnapshot::new();
        let mut manifest_files = std::collections::HashMap::new();
        manifest_files.insert("requirements.txt".to_string(), "flask==2.0".to_string());
        snap.non_rpm_software = Some(NonRpmSoftwareSection {
            items: vec![NonRpmItem {
                path: "/opt/app/venv".into(),
                name: "app-venv".into(),
                method: inspectah_core::util::METHOD_PYTHON_VENV.into(),
                confidence: "high".into(),
                disposition: Disposition::included(),
                packages: vec![LanguagePackage {
                    name: "flask".into(),
                    version: "2.0".into(),
                    pinned: false,
                }],
                manifest_files,
                ..Default::default()
            }],
            ..Default::default()
        });
        let session = RefineSession::new(snap);
        let json = serde_json::to_value(build_web_view(&session)).expect("serialize");

        let lang = json["language_packages"].as_array().unwrap();
        assert_eq!(lang.len(), 1);
        assert_eq!(lang[0]["ecosystem"], "pip");
        assert_eq!(lang[0]["path"], "/opt/app/venv");
        assert_eq!(lang[0]["packages"][0]["name"], "flask");
        assert_eq!(lang[0]["packages"][0]["detected_version"], "2.0");
        assert_eq!(lang[0]["packages"][0]["pinned"], false);
        assert_eq!(lang[0]["manifest_basis"], "requirements.txt");
        assert_eq!(lang[0]["disposition"]["include"], true);
        assert_eq!(lang[0]["has_c_extensions"], false);
        assert_eq!(lang[0]["system_site_packages"], false);
        assert_eq!(json["has_unmanaged_scan"], false);
    }

    #[test]
    fn build_web_view_includes_unmanaged_files() {
        use inspectah_core::types::nonrpm::{
            FileType, ProvenanceSignals, UnmanagedFile, UnmanagedFileSection,
        };

        let mut snap = InspectionSnapshot::new();
        snap.unmanaged_files = Some(UnmanagedFileSection {
            withheld: Vec::new(),
            items: vec![
                UnmanagedFile {
                    path: "/opt/splunk/bin/splunkd".into(),
                    size: 52428800,
                    file_type: FileType::ElfBinary,
                    provenance: ProvenanceSignals {
                        file_type: FileType::ElfBinary,
                        last_modified: 1700000000,
                        mutable: false,
                        writable_mount: false,
                        service_working_dir: false,
                    },
                    disposition: Disposition::included(),
                    under_var: false,
                    ..Default::default()
                },
                UnmanagedFile {
                    path: "/opt/splunk/etc/config.ini".into(),
                    size: 1024,
                    file_type: FileType::Config,
                    provenance: ProvenanceSignals {
                        file_type: FileType::Config,
                        last_modified: 1700000000,
                        mutable: true,
                        writable_mount: false,
                        service_working_dir: false,
                    },
                    disposition: Disposition::excluded(),
                    under_var: false,
                    ..Default::default()
                },
            ],
            usr_entries: Vec::new(),
            total_size: 52429824,
            total_count: 2,
        });
        let session = RefineSession::new(snap);
        let json = serde_json::to_value(build_web_view(&session)).expect("serialize");

        assert_eq!(json["has_unmanaged_scan"], true);
        let groups = json["unmanaged_files"].as_array().unwrap();
        // Both files under /opt/splunk — but in different subdirectories
        // /opt/splunk/bin and /opt/splunk/etc
        assert_eq!(groups.len(), 2);

        // Find the bin group
        let bin_group = groups
            .iter()
            .find(|g| g["directory"].as_str() == Some("/opt/splunk/bin"))
            .expect("bin group");
        let bin_items = bin_group["items"].as_array().unwrap();
        assert_eq!(bin_items.len(), 1);
        assert_eq!(bin_items[0]["path"], "/opt/splunk/bin/splunkd");
        assert_eq!(bin_items[0]["provenance"]["file_type"], "elf_binary");
        assert_eq!(bin_items[0]["disposition"]["include"], true);

        // Find the etc group
        let etc_group = groups
            .iter()
            .find(|g| g["directory"].as_str() == Some("/opt/splunk/etc"))
            .expect("etc group");
        let etc_items = etc_group["items"].as_array().unwrap();
        assert_eq!(etc_items.len(), 1);
        assert_eq!(etc_items[0]["disposition"]["include"], false);
        assert_eq!(etc_items[0]["provenance"]["mutability"], true);
    }

    /// A symlink's record holds no ownership by design (§ 3.2), so its
    /// provenance reads `(0, 0, "")` like an unread file, not the link's
    /// own `stat`.
    #[test]
    fn an_unmanaged_symlink_has_no_owner_in_its_provenance() {
        use inspectah_core::types::destination::Destination;
        use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
        use inspectah_core::types::ownership::{OwnershipSection, PathRecord};

        const LINK: &str = "/opt/app/current";
        let mut snap = InspectionSnapshot::new();
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: LINK.into(),
                file_type: FileType::Symlink,
                link_target: "v2".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let mut ownership = OwnershipSection::default();
        ownership.paths.insert(
            Destination::new(LINK).expect("valid path"),
            PathRecord::Symlink,
        );
        snap.ownership = Some(ownership);

        let json =
            serde_json::to_value(build_web_view(&RefineSession::new(snap))).expect("serialize");
        let item = &json["unmanaged_files"][0]["items"][0];
        assert_eq!(item["path"], LINK);
        assert_eq!(item["provenance"]["uid"], 0);
        assert_eq!(item["provenance"]["gid"], 0);
        assert_eq!(item["provenance"]["permissions"], "");
    }

    #[test]
    fn web_network_section_omits_empty_subsections() {
        use inspectah_refine::projection::{RefNMConnection, RefNetwork};

        let data = RefNetwork {
            connections: vec![RefNMConnection {
                name: "eth0".into(),
                conn_type: "ethernet".into(),
                method: "auto".into(),
                path: "/path".into(),
            }],
            firewall_zones: vec![],
            firewall_direct_rules: vec![],
            static_routes: vec![],
            ip_routes: vec![],
            ip_rules: vec![],
            resolv_provenance: String::new(),
            hosts_additions: vec![],
            proxy_env: vec![],
            has_ifcfg: false,
        };
        let section = web_network_section(&data);
        assert_eq!(section.subsections.len(), 1);
        assert_eq!(section.subsections[0].id, "connections");
    }

    #[test]
    fn web_kernel_boot_section_splits_customizations_and_defaults() {
        use inspectah_refine::projection::RefKernelBoot;

        let data = RefKernelBoot {
            tuned_active: Some("throughput-performance".into()),
            cmdline: Some("BOOT_IMAGE=/vmlinuz-5.14.0 root=/dev/mapper/rhel-root".into()),
            locale: Some(RefLocale::MatchesBase(LocaleSettings::parse(
                "LANG=en_US.UTF-8\n",
            ))),
            ..Default::default()
        };
        let section = web_kernel_boot_section(&data);

        assert!(section.items.is_empty(), "top-level items must be empty");
        assert_eq!(section.subsections.len(), 2);
        assert_eq!(section.subsections[0].id, "customizations");
        assert_eq!(
            section.subsections[0].display_name.as_deref(),
            Some("Customizations")
        );
        assert!(
            section.subsections[0]
                .items
                .iter()
                .any(|i| i.title == "Active tuned profile")
        );

        assert_eq!(section.subsections[1].id, "defaults_context");
        assert_eq!(
            section.subsections[1].display_name.as_deref(),
            Some("Defaults / Context")
        );
        assert!(
            section.subsections[1]
                .items
                .iter()
                .any(|i| i.title == "Kernel cmdline")
        );
        assert!(
            section.subsections[1]
                .items
                .iter()
                .any(|i| i.title == "Locale")
        );
    }

    /// A long cmdline is cut on a character boundary. Byte 77 here falls
    /// inside a two-byte character, which a byte slice would panic on.
    #[test]
    fn cmdline_subtitle_cuts_on_a_char_boundary() {
        let short = "BOOT_IMAGE=/vmlinuz root=/dev/sda1";
        let fits = "x".repeat(CMDLINE_SUBTITLE_MAX_CHARS);
        // 76 ASCII bytes, then 'é' spans bytes 76 and 77.
        let straddles = format!("{}é{}", "a".repeat(76), "b".repeat(20));
        let multibyte_fits = "é".repeat(CMDLINE_SUBTITLE_MAX_CHARS);
        let cases: [(&str, String); 4] = [
            (short, short.to_string()),
            (&fits, fits.clone()),
            (&straddles, format!("{}é...", "a".repeat(76))),
            (&multibyte_fits, multibyte_fits.clone()),
        ];
        for (cmdline, want) in cases {
            assert_eq!(cmdline_subtitle(cmdline), want, "cmdline {cmdline:?}");
        }

        let section = web_kernel_boot_section(&RefKernelBoot {
            cmdline: Some(straddles.clone()),
            ..Default::default()
        });
        let row = &section.subsections[0].items[0];
        assert_eq!(
            row.subtitle.as_deref(),
            Some(format!("{}é...", "a".repeat(76)).as_str())
        );
        assert_eq!(row.detail.as_deref(), Some(straddles.as_str()));
    }

    #[test]
    fn web_kernel_boot_section_omits_empty_customizations() {
        use inspectah_refine::projection::RefKernelBoot;

        let data = RefKernelBoot {
            cmdline: Some("BOOT_IMAGE=...".into()),
            locale: Some(RefLocale::MatchesBase(LocaleSettings::parse(
                "LANG=en_US.UTF-8\n",
            ))),
            ..Default::default()
        };
        let section = web_kernel_boot_section(&data);
        assert_eq!(section.subsections.len(), 1, "only non-empty subsections");
        assert_eq!(section.subsections[0].id, "defaults_context");
    }

    /// Each locale row, by subsection: the settings the Containerfile
    /// writes, or an emptied file, are a customization; settings the base
    /// already has, and those the Containerfile refuses, are context. The
    /// rows are read from a snapshot through the projection, so they
    /// follow the outcome the Containerfile writes from.
    #[test]
    fn web_kernel_boot_section_shows_the_locale_the_containerfile_writes() {
        use inspectah_core::baseline::BaselineData;
        use inspectah_core::types::kernelboot::KernelBootSection;
        use inspectah_refine::projection::project_ref_kernel_boot;

        let rows_for = |host: &str, base: &str| {
            let snap = InspectionSnapshot {
                kernel_boot: Some(KernelBootSection {
                    locale: Some(LocaleSettings::parse(host)),
                    ..Default::default()
                }),
                baseline: Some(BaselineData {
                    image_digest: String::new(),
                    packages: Default::default(),
                    extracted_at: String::new(),
                    release: Default::default(),
                    accounts: Default::default(),
                    paths: Default::default(),
                    installs_weak_deps: true,
                    locale: LocaleSettings::parse(base),
                    selinux: Default::default(),
                }),
                ..Default::default()
            };
            let section = web_kernel_boot_section(&project_ref_kernel_boot(&snap));
            section
                .subsections
                .iter()
                .flat_map(|sub| {
                    sub.items
                        .iter()
                        .filter(|i| i.title == "Locale")
                        .map(move |i| (sub.id.clone(), i.id.clone(), i.subtitle.clone()))
                })
                .collect::<Vec<_>>()
        };
        let row = |sub: &str, id: &str, subtitle: Option<&str>| {
            (sub.to_string(), id.to_string(), subtitle.map(String::from))
        };
        let cases = [
            (
                "carried",
                "LANG=en_GB.UTF-8\nLC_TIME=C.UTF-8\n",
                "",
                vec![row(
                    "customizations",
                    "locale",
                    Some("LANG=en_GB.UTF-8, LC_TIME=C.UTF-8"),
                )],
            ),
            (
                "matches the base",
                "LANG=C.UTF-8\n",
                "LANG=C.UTF-8\n",
                vec![row("defaults_context", "locale", Some("LANG=C.UTF-8"))],
            ),
            (
                "partly refused",
                "LANG=en_GB.UTF-8\nLC_TIME=$(reboot)\n",
                "",
                vec![
                    row("customizations", "locale", Some("LANG=en_GB.UTF-8")),
                    row(
                        "defaults_context",
                        "locale_not_written",
                        Some("LC_TIME=$(reboot)"),
                    ),
                ],
            ),
            (
                "wholly refused",
                "LANG=en_GB\\.UTF-8\n",
                "LANG=en_GB\\.UTF-8\n",
                vec![row(
                    "defaults_context",
                    "locale_not_written",
                    Some("LANG=en_GB\\.UTF-8"),
                )],
            ),
            (
                "the base's is emptied",
                "",
                "LANG=de_DE.UTF-8\n",
                vec![row("customizations", "locale", None)],
            ),
        ];
        for (case, host, base, expected) in cases {
            assert_eq!(rows_for(host, base), expected, "{case}");
        }
    }

    /// The timezone row, by subsection: a zone the Containerfile links is
    /// a customization; UTC, which the base already runs at, and a zone
    /// the Containerfile refuses are context.
    #[test]
    fn web_kernel_boot_section_shows_the_timezone_the_containerfile_sets() {
        use inspectah_core::types::kernelboot::KernelBootSection;
        use inspectah_refine::projection::project_ref_kernel_boot;

        let rows_for = |zone: &str| {
            let snap = InspectionSnapshot {
                kernel_boot: Some(KernelBootSection {
                    timezone: Some(zone.to_string()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let section = web_kernel_boot_section(&project_ref_kernel_boot(&snap));
            section
                .subsections
                .iter()
                .flat_map(|sub| {
                    sub.items
                        .iter()
                        .filter(|i| i.title == "Timezone")
                        .map(move |i| (sub.id.clone(), i.id.clone(), i.subtitle.clone()))
                })
                .collect::<Vec<_>>()
        };
        let row = |sub: &str, id: &str, subtitle: &str| {
            vec![(sub.to_string(), id.to_string(), Some(subtitle.to_string()))]
        };
        let cases = [
            (
                "America/New_York",
                row("customizations", "timezone", "America/New_York"),
            ),
            ("UTC", row("defaults_context", "timezone", "UTC")),
            (
                "Europe/$(id)",
                row("defaults_context", "timezone_not_written", "Europe/$(id)"),
            ),
        ];
        for (zone, expected) in cases {
            assert_eq!(rows_for(zone), expected, "{zone}");
        }
    }

    #[test]
    fn web_network_section_ifcfg_fields() {
        use inspectah_refine::projection::{RefNMConnection, RefNetwork};

        // Network with ifcfg connections
        let data = RefNetwork {
            connections: vec![RefNMConnection {
                name: "eth0".into(),
                conn_type: "ethernet".into(),
                method: "auto".into(),
                path: "/etc/sysconfig/network-scripts/ifcfg-eth0".into(),
            }],
            has_ifcfg: true,
            ..Default::default()
        };
        let section = web_network_section(&data);
        assert!(section.has_ifcfg, "has_ifcfg must be true");
        assert!(section.ifcfg_note.is_some(), "ifcfg_note must be populated");
        assert!(
            section
                .ifcfg_note
                .as_deref()
                .unwrap()
                .contains("ifcfg network scripts"),
            "note must reference ifcfg"
        );

        // Network without ifcfg connections
        let data_no_ifcfg = RefNetwork {
            connections: vec![RefNMConnection {
                name: "eth0".into(),
                conn_type: "ethernet".into(),
                method: "auto".into(),
                path: "/etc/NetworkManager/system-connections/eth0.nmconnection".into(),
            }],
            has_ifcfg: false,
            ..Default::default()
        };
        let section_no = web_network_section(&data_no_ifcfg);
        assert!(!section_no.has_ifcfg, "has_ifcfg must be false");
        assert!(section_no.ifcfg_note.is_none(), "no note when no ifcfg");
    }

    #[test]
    fn web_network_section_ifcfg_skipped_in_json_when_false() {
        use inspectah_refine::projection::RefNetwork;

        let data = RefNetwork::default();
        let section = web_network_section(&data);
        let json = serde_json::to_value(&section).unwrap();
        assert!(
            json.get("has_ifcfg").is_none(),
            "has_ifcfg false must be skipped in serialization"
        );
        assert!(
            json.get("ifcfg_note").is_none(),
            "ifcfg_note None must be skipped in serialization"
        );
    }

    // -- Task 7: `RepoGroupInfo`'s effective-member counts (§ 3.2) ----------

    /// § 8.8 "Hidden member": a `Verified` "vendor" repo with one included
    /// visible leaf ("a") and one actionable, unlocked, non-leaf dependency
    /// ("b") the display filter hides -- originally excluded at
    /// normalization, not `Investigate`. A baseline (even empty) is required
    /// so "a" normalizes to Site -> leaf -> included; "b" is left off
    /// `leaf_packages` so it normalizes to Site -> non-leaf -> excluded and
    /// the hidden-dependency filter drops it from `view.packages`.
    fn repo_group_info_for(section_id: &str) -> RepoGroupInfo {
        use inspectah_core::baseline::BaselineData;
        use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};

        let mut snap = InspectionSnapshot::new();
        snap.baseline = Some(BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::HashMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        });
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "a".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "vendor".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "b".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "vendor".into(),
                    disposition: Disposition::excluded(),
                    ..Default::default()
                },
            ],
            leaf_packages: Some(vec!["a.x86_64".into()]),
            repo_files: vec![RepoFile {
                path: "/etc/yum.repos.d/vendor.repo".into(),
                content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });

        let session = RefineSession::new(snap);
        let response = build_web_view(&session);
        response
            .repo_groups
            .into_iter()
            .find(|rg| rg.section_id == section_id)
            .expect("repo present in view")
    }

    /// Pre-task, `RepoGroupInfo` had no `effective_*` fields at all, so this
    /// fails to compile against pre-task code -- the strongest form of
    /// "fails before, passes after." What the old `package_count`-only
    /// computation reports for "vendor" is 1 (the visible leaf only); the
    /// effective set the control actually acts on is 2, with 1 included and
    /// 1 unlisted, which `package_count` alone cannot distinguish.
    #[test]
    fn repo_group_info_counts_the_effective_set_not_the_visible_one() {
        let rg = repo_group_info_for("vendor");
        assert_eq!(
            (
                rg.effective_member_count,
                rg.effective_included,
                rg.effective_unlisted,
                rg.package_count
            ),
            (2, 1, 1, 1)
        );
    }

    /// A `Verified` "vendor" repo with two actionable, unlocked members, used
    /// by `state_a`/`state_b` below. Mirrors
    /// `inspectah_refine`'s own `verified_repo_session` test fixture
    /// (`crates/refine/tests/session_test.rs`), rebuilt here because
    /// integration test fixtures aren't shared across crates.
    fn two_member_vendor_session() -> RefineSession {
        use inspectah_core::baseline::BaselineData;
        use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};

        let mut snap = InspectionSnapshot::new();
        snap.baseline = Some(BaselineData {
            image_digest: "sha256:test".into(),
            packages: std::collections::HashMap::new(),
            extracted_at: "2026-01-01T00:00:00Z".into(),
            release: Default::default(),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        });
        snap.rpm = Some(RpmSection {
            packages_added: vec![
                PackageEntry {
                    name: "a".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "vendor".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
                PackageEntry {
                    name: "b".into(),
                    arch: "x86_64".into(),
                    state: PackageState::Added,
                    source_repo: "vendor".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                },
            ],
            repo_files: vec![RepoFile {
                path: "/etc/yum.repos.d/vendor.repo".into(),
                content: "[vendor]\nname=Vendor\nbaseurl=http://example.invalid/vendor\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        RefineSession::new(snap)
    }

    /// `(enabled, effective_member_count, effective_included, effective_unlisted)`
    /// for the "vendor" repo, read the same way the § 6.3 Switch does.
    fn repo_disagreement_state(session: &RefineSession) -> (bool, usize, usize, usize) {
        let rg = build_web_view(session)
            .repo_groups
            .into_iter()
            .find(|rg| rg.section_id == "vendor")
            .expect("vendor repo present in view");
        (
            rg.kept,
            rg.effective_member_count,
            rg.effective_included,
            rg.effective_unlisted,
        )
    }

    /// State (a), § 8.8: enabled history (no repo op), both members
    /// individually excluded.
    fn state_a() -> (bool, usize, usize, usize) {
        use inspectah_refine::types::{ItemId, RefinementOp};

        let mut s = two_member_vendor_session();
        for name in ["a", "b"] {
            s.apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: name.into(),
                    arch: "x86_64".into(),
                },
                include: false,
                acknowledged: false,
            })
            .unwrap();
        }
        repo_disagreement_state(&s)
    }

    /// State (b), § 8.8: excluded history (a recorded repo exclude), both
    /// members individually included.
    fn state_b() -> (bool, usize, usize, usize) {
        use inspectah_refine::types::{ItemId, RefinementOp};

        let mut s = two_member_vendor_session();
        s.apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: "vendor".into(),
            },
            include: false,
            acknowledged: false,
        })
        .unwrap();
        for name in ["a", "b"] {
            s.apply(RefinementOp::SetInclude {
                item_id: ItemId::Package {
                    name: name.into(),
                    arch: "x86_64".into(),
                },
                include: true,
                acknowledged: false,
            })
            .unwrap();
        }
        repo_disagreement_state(&s)
    }

    /// § 8.8: the exact inputs the § 6.3 Switch reads, which § 8.12's
    /// frontend fixtures copy verbatim. Pre-task, `RepoGroupInfo` had no
    /// `effective_*` fields, so this fails to compile against pre-task code.
    #[test]
    fn build_repo_groups_reports_the_two_disagreement_states() {
        assert_eq!(state_a(), (true, 2, 0, 0)); // enabled, M=2, N=0, K=0
        assert_eq!(state_b(), (false, 2, 2, 0)); // excluded history, M=2, N=2, K=0
    }

    /// Spec § 7: every carried row kind serializes its host ownership
    /// record at the web boundary, so a field dropped between the
    /// projection and the view shows here.
    #[test]
    fn carried_rows_serialize_their_ownership_detail() {
        use inspectah_core::types::account_name::AccountName;
        use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
        use inspectah_core::types::destination::Destination;
        use inspectah_core::types::network::{FirewallZone, NetworkSection};
        use inspectah_core::types::nonrpm::{UnmanagedFile, UnmanagedFileSection};
        use inspectah_core::types::ownership::{AccountRef, Mode, OwnershipSection, PathRecord};
        use inspectah_core::types::rpm::{RepoFile, RpmSection};
        use inspectah_core::types::units::{SystemdDropIn, UnitSection};

        const CONFIG: (&str, u16) = ("/etc/app/app.conf", 0o600);
        const REPO: (&str, u16) = ("/etc/yum.repos.d/site.repo", 0o640);
        const ZONE: (&str, u16) = ("/etc/firewalld/zones/public.xml", 0o604);
        const DROP_IN: (&str, u16) = ("/etc/systemd/system/sshd.service.d/override.conf", 0o620);
        const UNMANAGED: (&str, u16) = ("/opt/app/app.ini", 0o440);

        let root = || AccountRef::Named {
            name: AccountName::parse("root").expect("valid name"),
            id: 0,
        };
        let mut ownership = OwnershipSection::default();
        for (path, mode) in [CONFIG, REPO, ZONE, DROP_IN, UNMANAGED] {
            ownership.paths.insert(
                Destination::new(path).expect("path"),
                PathRecord::File {
                    host: Ownership::Recorded {
                        owner: root(),
                        group: root(),
                        mode: Mode::new(mode).expect("mode"),
                    },
                    clamp: None,
                },
            );
        }
        let mut snap = InspectionSnapshot::new();
        snap.config = Some(ConfigSection {
            files: vec![ConfigFileEntry {
                path: CONFIG.0.into(),
                kind: ConfigFileKind::Unowned,
                content: "x\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.rpm = Some(RpmSection {
            repo_files: vec![RepoFile {
                path: REPO.0.into(),
                content: "[site]\nbaseurl=https://repo.example.com/\nenabled=1\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.network = Some(NetworkSection {
            firewall_zones: vec![FirewallZone {
                path: ZONE.0.into(),
                name: "public".into(),
                content: "<zone/>\n".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "sshd.service".into(),
                path: DROP_IN.0.into(),
                content: "[Service]\nNice=5\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: UNMANAGED.0.into(),
                file_type: FileType::Config,
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.ownership = Some(ownership);
        let session = RefineSession::new(snap);

        let view = serde_json::to_value(build_web_view(&session)).expect("serialize");
        let mode = |row: &serde_json::Value| row["ownership"]["host"]["mode"].clone();
        let find = |list: &serde_json::Value, key: &str, path: &str| {
            list.as_array()
                .expect("a list")
                .iter()
                .find(|r| r.pointer(key) == Some(&serde_json::Value::from(path)))
                .unwrap_or_else(|| panic!("a row at {path}"))
                .clone()
        };
        let octal = |m: u16| format!("{m:04o}");
        assert_eq!(
            mode(&find(&view["config_files"], "/entry/path", CONFIG.0)),
            octal(CONFIG.1)
        );
        assert_eq!(
            mode(&find(&view["repo_owned"], "/destination", REPO.0)),
            octal(REPO.1)
        );
        assert_eq!(
            mode(&find(&view["unit_dropins"], "/path", DROP_IN.0)),
            octal(DROP_IN.1)
        );
        assert_eq!(
            mode(&view["unmanaged_files"][0]["items"][0]),
            octal(UNMANAGED.1)
        );

        let sections =
            serde_json::to_value(build_web_sections(&session.reference())).expect("serialize");
        let zone = sections
            .as_array()
            .expect("sections")
            .iter()
            .flat_map(|s| s["subsections"].as_array().cloned().unwrap_or_default())
            .flat_map(|sub| sub["items"].as_array().cloned().unwrap_or_default())
            .find(|item| item["title"] == "public")
            .expect("the firewall zone row");
        assert_eq!(mode(&zone), octal(ZONE.1));
    }
}
