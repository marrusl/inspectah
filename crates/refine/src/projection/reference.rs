use std::collections::HashSet;
use std::path::Path;

use inspectah_core::locale::locale_outcome;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::timezone::timezone_outcome;
use inspectah_core::types::config::ConfigCategory;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::ownership::PathRecord;
use inspectah_core::types::rpm::VersionChangeDirection;
use inspectah_core::types::selinux::{FcontextRule, ModuleOrigin};
use inspectah_core::types::units::{UnitName, UnitState};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::render::configtree::staged_writes;
use inspectah_pipeline::render::unit_plan::plan_units;
use inspectah_pipeline::render::var_dirs::{
    EffectiveBacking, effective_var_backing, left_out_of_var_provisioning,
};

use super::types::DECIDED_UNDER_CONFIG_FILES;
use super::types::{
    CollectedSections, ContainerMount, EmptyReason, GenericRefItem, RefAlternativeEntry,
    RefComposeItem, RefConfigRef, RefContainers, RefCredentialRef, RefDropInItem,
    RefFirewallDirectRule, RefFirewallZone, RefFlatpakRefItem, RefFstabEntry, RefKernelBoot,
    RefLocale, RefLvmVolume, RefMountPoint, RefNMConnection, RefNetwork, RefOmittedService,
    RefProxyEnv, RefQuadletItem, RefRunningContainerItem, RefServiceAdvisory, RefServiceItem,
    RefServiceWarning, RefServices, RefStaticRoute, RefStorage, RefTimezone, RefVarDirectory,
    RefVarOutcome, RefVersionChangeItem, RefVersionChanges, ReferenceProjection, ScheduledSource,
    TimerUnitLink,
};

/// A carried row's read-only ownership detail (§ 7 of the carried-file
/// ownership spec): the record at the row's own `path` in
/// `ownership.paths`, which holds the host owner, group and mode and the
/// clamp. `None` when the scan recorded nothing there, or `path` is not
/// an image path. Every row kind that shows the detail reads it here.
/// Refine's only write to the section is a fleet path's record following
/// its selected variant (convergence spec § 6.10, decision 59), so on a
/// projected snapshot the detail is what the selected variant's hosts
/// recorded, and on a single host what the scan saw.
pub fn row_ownership(snap: &InspectionSnapshot, path: &str) -> Option<PathRecord> {
    let dest = Destination::new(path).ok()?;
    snap.ownership.as_ref()?.paths.get(&dest).cloned()
}

/// Project version changes from snapshot into reference format.
///
/// Logic follows the two-state empty reason pattern:
/// - `DataUnavailable`: No rpm section exists
/// - `ZeroDrift`: Baseline exists but no version changes detected
pub fn project_ref_version_changes(snap: &InspectionSnapshot) -> RefVersionChanges {
    let rpm = match &snap.rpm {
        None => {
            return RefVersionChanges {
                downgrades: Vec::new(),
                upgrades: Vec::new(),
                empty_reason: Some(EmptyReason::DataUnavailable),
            };
        }
        Some(rpm) => rpm,
    };

    if rpm.version_changes.is_empty() {
        return RefVersionChanges {
            downgrades: Vec::new(),
            upgrades: Vec::new(),
            empty_reason: Some(EmptyReason::ZeroDrift),
        };
    }

    // Partition by direction
    let mut downgrades = Vec::new();
    let mut upgrades = Vec::new();

    for vc in &rpm.version_changes {
        let item = RefVersionChangeItem {
            name: vc.name.clone(),
            arch: vc.arch.clone(),
            host_version: vc.host_version.clone(),
            base_version: vc.base_version.clone(),
            host_epoch: vc.host_epoch.clone(),
            base_epoch: vc.base_epoch.clone(),
            direction: vc.direction.clone(),
        };

        match vc.direction {
            VersionChangeDirection::Downgrade => downgrades.push(item),
            VersionChangeDirection::Upgrade => upgrades.push(item),
        }
    }

    RefVersionChanges {
        downgrades,
        upgrades,
        empty_reason: None,
    }
}

/// Project service data from snapshot into reference format.
///
/// Categorization mirrors `normalize_services` in handlers.rs:
/// 1. **Divergent** — units in `state_changes` whose current state differs from preset default
/// 2. **Preset-matched with drop-ins** — units matching preset but carrying drop-in overrides
/// 3. **Preset-unknown enabled** — enabled units not in divergent or matched sets
/// 4. **Preset-unknown disabled** — disabled units not in divergent or matched sets
/// 5. **Standalone drop-ins** — drop-ins for units not covered by any of the above
///
/// Omitted/advisory data comes from `plan_units` in the pipeline crate.
/// Warnings are filtered from `snap.warnings` where `inspector == "units"`.
///
/// `uploads` are the uploads the export proved.
pub fn project_ref_services(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> RefServices {
    let svc = match &snap.units {
        Some(s) => s,
        None => return RefServices::default(),
    };

    let render_plan = plan_units(snap, &staged_writes(snap), uploads);

    let matched_set: HashSet<&str> = svc
        .inventory
        .iter()
        .filter(|e| e.matches_preset())
        .map(|e| e.unit.as_str())
        .collect();
    let divergent_set: HashSet<&str> = svc
        .state_changes
        .iter()
        .map(|sc| sc.unit().name().as_str())
        .collect();
    let enabled = || {
        svc.inventory
            .iter()
            .filter(|e| e.state == UnitState::Enabled)
    };
    let disabled = || {
        svc.inventory
            .iter()
            .filter(|e| e.state == UnitState::Disabled)
    };
    let enabled_set: HashSet<&str> = enabled().map(|e| e.unit.as_str()).collect();
    let disabled_set: HashSet<&str> = disabled().map(|e| e.unit.as_str()).collect();

    // Build drop-in lookup: units covered by any category get their drop-ins
    // folded in; everything else is standalone.
    let mut dropin_by_unit: std::collections::HashMap<&str, Vec<String>> =
        std::collections::HashMap::new();
    let mut standalone_dropins = Vec::new();
    for d in &svc.drop_ins {
        if divergent_set.contains(d.unit.as_str())
            || matched_set.contains(d.unit.as_str())
            || enabled_set.contains(d.unit.as_str())
            || disabled_set.contains(d.unit.as_str())
        {
            dropin_by_unit
                .entry(d.unit.as_str())
                .or_default()
                .push(d.content.clone());
        } else {
            standalone_dropins.push(RefDropInItem {
                unit: d.unit.clone(),
                path: d.path.clone(),
                content: d.content.clone(),
            });
        }
    }

    // Collect omitted unit names so they are excluded from the main list.
    // Only the package reasons, as before the plan declined for its own
    // files: the rows that show the other reasons are a later task's.
    let omitted_units: HashSet<&str> = render_plan
        .declined
        .iter()
        .filter(|(_, _, reason)| reason.owning_package().is_some())
        .map(|(name, _, _)| name.as_str())
        .collect();

    // 1. Divergent items (from state_changes)
    let mut divergent = Vec::new();
    for sc in &svc.state_changes {
        if omitted_units.contains(sc.unit().name().as_str()) {
            continue;
        }
        divergent.push(RefServiceItem {
            unit: sc.unit().name().as_str().to_owned(),
            current_state: sc.current_state(),
            default_state: sc.default_state,
            owning_package: sc.unit().owning_package().map(str::to_owned),
            dropin_contents: dropin_by_unit
                .get(sc.unit().name().as_str())
                .cloned()
                .unwrap_or_default(),
        });
    }

    // 2. Preset-matched with drop-in (without drop-in are suppressed entirely)
    let mut preset_matched_with_dropins = Vec::new();
    for entry in svc.inventory.iter().filter(|e| e.matches_preset()) {
        if let Some(contents) = dropin_by_unit.get(entry.unit.as_str()) {
            preset_matched_with_dropins.push(RefServiceItem {
                unit: entry.unit.as_str().to_owned(),
                current_state: entry.state,
                default_state: None, // matched means current == default; no divergence to record
                owning_package: None,
                dropin_contents: contents.clone(),
            });
        }
    }

    // 3. Preset-unknown enabled units (not divergent, not matched)
    let mut preset_unknown_enabled = Vec::new();
    for entry in enabled() {
        let unit_name = entry.unit.as_str();
        if !divergent_set.contains(unit_name) && !matched_set.contains(unit_name) {
            preset_unknown_enabled.push(RefServiceItem {
                unit: unit_name.to_owned(),
                current_state: UnitState::Enabled,
                default_state: None,
                owning_package: None,
                dropin_contents: dropin_by_unit.get(unit_name).cloned().unwrap_or_default(),
            });
        }
    }

    // 4. Preset-unknown disabled units (not divergent, not matched)
    let mut preset_unknown_disabled = Vec::new();
    for entry in disabled() {
        let unit_name = entry.unit.as_str();
        if !divergent_set.contains(unit_name) && !matched_set.contains(unit_name) {
            preset_unknown_disabled.push(RefServiceItem {
                unit: unit_name.to_owned(),
                current_state: UnitState::Disabled,
                default_state: None,
                owning_package: None,
                dropin_contents: Vec::new(),
            });
        }
    }

    // Omitted services (owning package excluded, or proven absent)
    let omitted: Vec<RefOmittedService> = render_plan
        .declined
        .iter()
        .filter_map(|(name, _, reason)| {
            Some(RefOmittedService {
                unit: name.as_str().to_owned(),
                package: reason.owning_package()?.to_owned(),
                reason: reason.clone(),
            })
        })
        .collect();

    // Service advisories (presence uncertain)
    let advisories: Vec<RefServiceAdvisory> = render_plan
        .advisories
        .iter()
        .map(|a| RefServiceAdvisory {
            unit: a.unit.as_str().to_owned(),
            owning_package: a.owning_package.clone(),
            reasons: a.reasons.clone(),
        })
        .collect();

    // Service warnings (from collector)
    let warnings: Vec<RefServiceWarning> = snap
        .warnings
        .iter()
        .filter(|w| w.inspector == "units")
        .map(|w| {
            let unit = w
                .extra
                .get("unit")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            RefServiceWarning {
                unit,
                message: w.message.clone(),
            }
        })
        .collect();

    RefServices {
        divergent,
        preset_matched_with_dropins,
        preset_unknown_enabled,
        preset_unknown_disabled,
        standalone_dropins,
        omitted,
        advisories,
        warnings,
    }
}

/// Project container data from snapshot into reference format.
///
/// Extracts four container subsections:
/// - **Quadlets** — systemd-managed container units
/// - **Compose files** — docker-compose/podman-compose definitions
/// - **Running containers** — live container state at scan time
/// - **Flatpaks** — installed Flatpak applications
pub fn project_ref_containers(snap: &InspectionSnapshot) -> RefContainers {
    let ct = match &snap.containers {
        Some(c) => c,
        None => return RefContainers::default(),
    };

    let quadlets = ct
        .quadlet_units
        .iter()
        .map(|q| RefQuadletItem {
            name: q.name.clone(),
            image: q.image.clone(),
            path: q.path.clone(),
            content: q.content.clone(),
            ports: q.ports.clone(),
            volumes: q.volumes.clone(),
        })
        .collect();

    let compose_files = ct
        .compose_files
        .iter()
        .map(|cf| RefComposeItem {
            path: cf.path.clone(),
            services: cf.images.clone(),
            include: cf.disposition.is_included(),
        })
        .collect();

    let running_containers = ct
        .running_containers
        .iter()
        .map(|rc| RefRunningContainerItem {
            id: rc.id.clone(),
            name: rc.name.clone(),
            image: rc.image.clone(),
            status: rc.status.clone(),
            env: rc.env.clone(),
            mounts: rc
                .mounts
                .iter()
                .map(|m| ContainerMount {
                    mount_type: m.mount_type.clone(),
                    source: m.source.clone(),
                    destination: m.destination.clone(),
                })
                .collect(),
            restart_policy: rc.restart_policy.clone(),
        })
        .collect();

    let flatpaks = ct
        .flatpak_apps
        .iter()
        .map(|f| RefFlatpakRefItem {
            app_id: f.app_id.clone(),
            origin: f.origin.clone(),
            branch: f.branch.clone(),
            remote: f.remote.clone(),
            remote_url: f.remote_url.clone(),
        })
        .collect();

    RefContainers {
        quadlets,
        compose_files,
        running_containers,
        flatpaks,
    }
}

/// The config categories whose files are kernel and boot subject matter.
///
/// This reads the walker's own classification rather than re-asking the
/// path: the walker owns `/etc`, and a second path test here would be a
/// second answer to a question its owner already answered.
const KERNEL_BOOT_CONFIG_CATEGORIES: &[ConfigCategory] = &[
    ConfigCategory::KernelModule,
    ConfigCategory::Initramfs,
    ConfigCategory::Sysctl,
    ConfigCategory::Tuned,
];

/// Project kernel/boot data from snapshot into reference format.
///
/// Extracts kernel command line, GRUB defaults, tuned profile,
/// locale/timezone, alternatives, and pointers at the
/// `config.files` entries that carry kernel and boot configuration.
///
/// String fields use `Option<String>` with `None` for empty values so the web
/// adapter can distinguish "not collected" from "collected but empty".
pub fn project_ref_kernel_boot(snap: &InspectionSnapshot) -> RefKernelBoot {
    let customizations_from_config: Vec<RefConfigRef> = snap
        .config
        .iter()
        .flat_map(|config| &config.files)
        .filter(|entry| KERNEL_BOOT_CONFIG_CATEGORIES.contains(&entry.category))
        .map(|entry| RefConfigRef {
            path: entry.path.clone(),
            category: entry.category.clone(),
            disposition: entry.disposition.clone(),
            locked: entry.disposition.is_locked(),
            shadowed_by: entry.shadowed_by.clone(),
        })
        .collect();

    let kb = match &snap.kernel_boot {
        Some(k) => k,
        None => {
            return RefKernelBoot {
                customizations_from_config,
                ..Default::default()
            };
        }
    };

    let non_empty = |s: &str| -> Option<String> {
        if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        }
    };

    RefKernelBoot {
        cmdline: non_empty(&kb.cmdline),
        tuned_active: non_empty(&kb.tuned_active),
        tuned_disposition: kb.tuned_disposition.clone(),
        locale: match locale_outcome(snap) {
            Some(outcome) => Some(RefLocale::Export(outcome)),
            None => kb
                .locale
                .clone()
                .filter(|l| !l.is_empty())
                .map(RefLocale::MatchesBase),
        },
        timezone: match timezone_outcome(snap) {
            Some(outcome) => Some(RefTimezone::Export(outcome)),
            None => kb.timezone.clone().map(RefTimezone::MatchesBase),
        },
        customizations_from_config,
        alternatives: kb
            .alternatives
            .iter()
            .map(|a| RefAlternativeEntry {
                name: a.name.clone(),
                path: a.path.clone(),
                status: a.status.clone(),
            })
            .collect(),
    }
}

/// Project network data from snapshot into reference format.
///
/// Extracts NM connections, firewall zones/direct rules, static routes,
/// ip routes/rules, resolv provenance, hosts additions, and proxy env.
pub fn project_ref_network(snap: &InspectionSnapshot) -> RefNetwork {
    let net = match &snap.network {
        Some(n) => n,
        None => return RefNetwork::default(),
    };

    let connections = net
        .connections
        .iter()
        .map(|c| RefNMConnection {
            name: c.name.clone(),
            conn_type: c.conn_type.clone(),
            method: c.method.clone(),
            path: c.path.clone(),
        })
        .collect();

    let firewall_zones = net
        .firewall_zones
        .iter()
        .map(|z| RefFirewallZone {
            name: z.name.clone(),
            path: z.path.clone(),
            content: z.content.clone(),
            services: z.services.clone(),
            ports: z.ports.clone(),
            rich_rules: z.rich_rules.clone(),
            ownership: row_ownership(snap, &z.path),
        })
        .collect();

    let firewall_direct_rules = net
        .firewall_direct_rules
        .iter()
        .map(|r| RefFirewallDirectRule {
            ipv: r.ipv.clone(),
            table: r.table.clone(),
            chain: r.chain.clone(),
            priority: r.priority.clone(),
            args: r.args.clone(),
        })
        .collect();

    let static_routes = net
        .static_routes
        .iter()
        .map(|s| RefStaticRoute {
            path: s.path.clone(),
            name: s.name.clone(),
        })
        .collect();

    let proxy_env = net
        .proxy
        .iter()
        .map(|p| RefProxyEnv {
            source: p.source.clone(),
            line: p.line.clone(),
        })
        .collect();

    RefNetwork {
        connections,
        firewall_zones,
        firewall_direct_rules,
        static_routes,
        ip_routes: net.ip_routes.clone(),
        ip_rules: net.ip_rules.clone(),
        resolv_provenance: net.resolv_provenance.clone(),
        hosts_additions: net.hosts_additions.clone(),
        proxy_env,
        has_ifcfg: net.has_ifcfg_connections(),
    }
}

/// Project storage data from snapshot into reference format.
///
/// Extracts fstab entries, mount points, LVM volumes, /var directories,
/// and credential references.
pub fn project_ref_storage(snap: &InspectionSnapshot, uploads: &VerifiedUploads) -> RefStorage {
    let st = match &snap.storage {
        Some(s) => s,
        None => return RefStorage::default(),
    };

    let fstab_entries = st
        .fstab_entries
        .iter()
        .map(|e| RefFstabEntry {
            device: e.device.clone(),
            mount_point: e.mount_point.clone(),
            fstype: e.fstype.clone(),
            options: e.options.clone(),
            include: e.disposition.is_included(),
            locked: e.disposition.is_locked(),
            attention_reason: None,
        })
        .collect();

    let mount_points = st
        .mount_points
        .iter()
        .map(|m| RefMountPoint {
            target: m.target.clone(),
            source: m.source.clone(),
            fstype: m.fstype.clone(),
            options: m.options.clone(),
        })
        .collect();

    let lvm_volumes = st
        .lvm_info
        .iter()
        .map(|v| RefLvmVolume {
            vg_name: v.vg_name.clone(),
            lv_name: v.lv_name.clone(),
            lv_size: v.lv_size.clone(),
        })
        .collect();

    // `effective_var_backing` answers in `storage.var_directories`
    // order, so the outcome is zipped onto the directory it belongs to
    // rather than looked up by path. `zip` truncates to the shorter
    // side in silence, so the lengths are checked first and in release
    // too: the first filter anyone adds to `effective_var_backing`
    // would otherwise drop the tail of this projection, in the web view,
    // with nothing saying so.
    let outcomes = effective_var_backing(snap, uploads);
    assert_eq!(
        st.var_directories.len(),
        outcomes.len(),
        "effective_var_backing must answer once per /var directory, in order"
    );
    let var_directories = st
        .var_directories
        .iter()
        .zip(outcomes)
        .map(|(d, outcome)| {
            debug_assert_eq!(d.path, outcome.path);
            // A carried creator still makes a left-out directory, so only
            // the outcomes that would put a line in `migrated-var.conf`
            // give way to the § 7.9 drop.
            let shown = match outcome.outcome {
                EffectiveBacking::Carried => RefVarOutcome::Export(EffectiveBacking::Carried),
                _ if left_out_of_var_provisioning(&d.path) => RefVarOutcome::NotProvisioned,
                backing => RefVarOutcome::Export(backing),
            };
            RefVarDirectory {
                path: d.path.clone(),
                ownership: d.ownership.clone(),
                source: outcome.source,
                outcome: shown,
            }
        })
        .collect();

    let credential_refs = st
        .credential_refs
        .iter()
        .map(|c| RefCredentialRef {
            credential_path: c.credential_path.clone(),
            mount_point: c.mount_point.clone(),
            source: c.source.clone(),
        })
        .collect();

    let unbacked_var_paths = st
        .unbacked_var_advisory
        .as_ref()
        .map(|adv| adv.paths.clone())
        .unwrap_or_default();

    RefStorage {
        fstab_entries,
        mount_points,
        lvm_volumes,
        var_directories,
        credential_refs,
        unbacked_var_paths,
    }
}

/// The unit a collected timer `name` is, and whether the units section
/// records a state change for it, which is what puts a row in
/// `unit_states` (§ 11.1). `None` when `<name>.timer` is not a unit name.
fn timer_unit_link(snap: &InspectionSnapshot, name: &str) -> Option<TimerUnitLink> {
    let unit = UnitName::try_from(format!("{name}.timer")).ok()?;
    let unit_row = snap.units.as_ref().is_some_and(|units| {
        units
            .state_changes
            .iter()
            .any(|change| *change.unit().name() == unit)
    });
    Some(TimerUnitLink { unit, unit_row })
}

/// Project scheduled tasks from snapshot into generic reference items.
///
/// Maps four task types to `GenericRefItem`:
/// - **CronJob**: key = file basename, summary = source, tags = `["cron"]`
/// - **SystemdTimer**: key = timer name, summary = on_calendar, content = description + exec_start, tags = `["timer"]`, and the unit it links to (`unit_link`)
/// - **AtJob**: key = file name, summary = `user: command`, content = working_dir, tags = `["at"]`
/// - **GeneratedTimerUnit**: key = unit name, summary = cron_expr, content = source_path + command, tags = `["generated-timer"]`
fn project_ref_scheduled_tasks(snap: &InspectionSnapshot) -> Vec<GenericRefItem> {
    let sched = match &snap.scheduled_tasks {
        Some(s) => s,
        None => return Vec::new(),
    };

    let mut items = Vec::new();

    for cj in &sched.cron_jobs {
        let basename = Path::new(&cj.path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| cj.path.clone());
        items.push(GenericRefItem {
            id: cj.path.clone(),
            key: basename,
            summary: if cj.source.is_empty() {
                None
            } else {
                Some(cj.source.clone())
            },
            content: None,
            tags: vec!["cron".into(), cj.path.clone()],
            unit_link: None,
            scheduled: Some(ScheduledSource::CronJob {
                path: cj.path.clone(),
            }),
        });
    }

    for st in &sched.systemd_timers {
        let mut content_parts = Vec::new();
        if !st.description.is_empty() {
            content_parts.push(st.description.clone());
        }
        if !st.exec_start.is_empty() {
            content_parts.push(st.exec_start.clone());
        }
        items.push(GenericRefItem {
            id: st.name.clone(),
            key: st.name.clone(),
            summary: if st.on_calendar.is_empty() {
                None
            } else {
                Some(st.on_calendar.clone())
            },
            content: if content_parts.is_empty() {
                None
            } else {
                Some(content_parts.join("\n"))
            },
            tags: vec!["timer".into()],
            unit_link: timer_unit_link(snap, &st.name),
            scheduled: Some(ScheduledSource::Timer {
                path: st.path.clone(),
                name: st.name.clone(),
            }),
        });
    }

    for aj in &sched.at_jobs {
        items.push(GenericRefItem {
            id: aj.file.clone(),
            key: aj.file.clone(),
            summary: Some(format!("{}: {}", aj.user, aj.command)),
            content: if aj.working_dir.is_empty() {
                None
            } else {
                Some(aj.working_dir.clone())
            },
            tags: vec!["at".into()],
            unit_link: None,
            scheduled: Some(ScheduledSource::AtJob {
                file: aj.file.clone(),
            }),
        });
    }

    for (index, gtu) in sched.generated_timer_units.iter().enumerate() {
        let mut content_parts = Vec::new();
        if !gtu.source_path.is_empty() {
            content_parts.push(gtu.source_path.clone());
        }
        if !gtu.command.is_empty() {
            content_parts.push(gtu.command.clone());
        }
        items.push(GenericRefItem {
            id: gtu.name.clone(),
            key: gtu.name.clone(),
            summary: if gtu.cron_expr.is_empty() {
                None
            } else {
                Some(gtu.cron_expr.clone())
            },
            content: if content_parts.is_empty() {
                None
            } else {
                Some(content_parts.join("\n"))
            },
            tags: vec!["generated-timer".into()],
            unit_link: None,
            scheduled: Some(ScheduledSource::GeneratedTimer {
                index,
                name: gtu.name.clone(),
            }),
        });
    }

    items
}

/// Project non-RPM software from snapshot into generic reference items.
///
/// Maps two item types to `GenericRefItem`:
/// - **NonRpmItem**: key = name, summary = `method (confidence)`,
///   content = path (+ pip packages if present), tags = `["non-rpm"]`
/// - **ConfigFileEntry** (env_files): key = file basename, summary = kind label,
///   content = file content, tags = `["env-file"]`
fn project_ref_non_rpm(snap: &InspectionSnapshot) -> Vec<GenericRefItem> {
    let nrpm = match &snap.non_rpm_software {
        Some(n) => n,
        None => return Vec::new(),
    };

    let mut items = Vec::new();

    for item in &nrpm.items {
        let subtitle = if item.version.is_empty() {
            format!("{} ({})", item.method, item.confidence)
        } else {
            format!("{} {} ({})", item.method, item.version, item.confidence)
        };
        let detail = if !item.packages.is_empty() {
            let pkg_list: Vec<String> = item
                .packages
                .iter()
                .map(|p| {
                    if p.version.is_empty() {
                        p.name.clone()
                    } else {
                        format!("{}=={}", p.name, p.version)
                    }
                })
                .collect();
            Some(format!("{}\n{}", item.path, pkg_list.join(", ")))
        } else if item.path.is_empty() {
            None
        } else {
            Some(item.path.clone())
        };

        let mut tags = vec!["non-rpm".into()];
        if !item.lang.is_empty() {
            tags.push(item.lang.clone());
        }

        items.push(GenericRefItem {
            id: item.name.clone(),
            key: item.name.clone(),
            summary: Some(subtitle),
            content: detail,
            tags,
            unit_link: None,
            scheduled: None,
        });
    }

    for ef in &nrpm.env_files {
        let basename = Path::new(&ef.path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| ef.path.clone());
        let kind_str = match ef.kind {
            inspectah_core::types::config::ConfigFileKind::RpmOwnedDefault => "rpm-default",
            inspectah_core::types::config::ConfigFileKind::RpmOwnedModified => "rpm-modified",
            inspectah_core::types::config::ConfigFileKind::Unowned => "unowned",
            inspectah_core::types::config::ConfigFileKind::Orphaned => "orphaned",
            inspectah_core::types::config::ConfigFileKind::BaselineMatch => "baseline-match",
        };
        items.push(GenericRefItem {
            id: ef.path.clone(),
            key: basename,
            summary: Some(kind_str.to_string()),
            content: if ef.content.is_empty() {
                None
            } else {
                Some(ef.content.clone())
            },
            tags: vec!["env-file".into(), ef.path.clone()],
            unit_link: None,
            scheduled: None,
        });
    }

    items
}

/// Project security & access control data from snapshot into generic reference items.
///
/// Maps multiple SELinux-section subtypes to `GenericRefItem`:
/// - **mode**: synthetic item with key `"SELinux mode"`, summary = mode string
/// - **FIPS mode**: always emitted, summary = `"enabled"` / `"disabled"` /
///   `"not read"`
/// - **SelinuxPortLabel**: key = `protocol/port`, summary = label type, tags = `["port-label"]`
/// - **boolean_overrides**: key = boolean name, summary = `on` / `off`, tags = `["boolean"]`
/// - **boolean_conflicts**: key = boolean name, summary = each value and the
///   hosts that set it, tags = `["boolean", "conflict"]`
/// - **custom_modules**: key = module name, tags = `["module"]`
/// - **disabled_modules**: id = `disabled:<name>`, key = module name,
///   summary says whether it is a custom one, tags = `["module", "disabled"]`
/// - **fcontext_rules**: key = rule identity (spec, or `subject = labeled_like`
///   for an equivalence, or the raw text for an unparsed line), tags = `["fcontext"]`
/// - **PAM and audit files**: one pointer row per `config.files` entry with
///   category `Pam` or `Audit`, keyed by its path and carrying no content,
///   because the decision and the content both live under Configuration
///   Files (§ 3.6)
fn project_ref_selinux(snap: &InspectionSnapshot) -> Vec<GenericRefItem> {
    // A section that holds nothing read only names a fleet's hosts: it
    // projects as no section.
    let Some(se) = snap.selinux.as_ref().filter(|s| s.any_read()) else {
        return Vec::new();
    };

    let mut items = Vec::new();

    // Mode
    if se.mode.any_read() {
        items.push(GenericRefItem {
            id: "selinux_mode".into(),
            key: "SELinux mode".into(),
            summary: Some(se.mode.booted_summary()),
            content: None,
            tags: vec!["mode".into()],
            unit_link: None,
            scheduled: None,
        });
    }

    // FIPS mode — always emitted
    {
        let fips_label = match se.fips_mode {
            Some(true) => "enabled",
            Some(false) => "disabled",
            None => "not read",
        };
        items.push(GenericRefItem {
            id: "fips_mode".into(),
            key: "FIPS mode".into(),
            summary: Some(fips_label.into()),
            content: None,
            tags: vec!["fips".into()],
            unit_link: None,
            scheduled: None,
        });
    }

    // Port labels
    for pl in &se.port_labels {
        let id = format!("{}/{}", pl.protocol, pl.port);
        items.push(GenericRefItem {
            id: id.clone(),
            key: id,
            summary: Some(pl.label_type.clone()),
            content: None,
            tags: vec!["port-label".into()],
            unit_link: None,
            scheduled: None,
        });
    }

    // Boolean overrides
    for bo in &se.boolean_overrides {
        items.push(GenericRefItem {
            id: bo.name.clone(),
            key: bo.name.clone(),
            summary: Some(bo.value_word().into()),
            content: None,
            tags: vec!["boolean".into()],
            unit_link: None,
            scheduled: None,
        });
    }

    // Booleans a fleet's hosts set differently: one row each, never two
    // rows with one name.
    for conflict in &se.boolean_conflicts {
        items.push(GenericRefItem {
            id: conflict.name.clone(),
            key: conflict.name.clone(),
            summary: Some(format!(
                "set differently: on on {}; off on {}",
                conflict.on_hosts.join(", "),
                conflict.off_hosts.join(", ")
            )),
            content: None,
            tags: vec!["boolean".into(), "conflict".into()],
            unit_link: None,
            scheduled: None,
        });
    }

    // Custom modules
    for module in &se.custom_modules {
        items.push(GenericRefItem {
            id: module.name.to_string(),
            key: module.name.to_string(),
            summary: Some("custom module".into()),
            content: None,
            tags: vec!["module".into()],
            unit_link: None,
            scheduled: None,
        });
    }

    // Modules turned off with `semodule -d`.
    for module in &se.disabled_modules {
        let summary = match module.origin {
            ModuleOrigin::Local => "custom module, disabled",
            ModuleOrigin::Packaged => "disabled",
        };
        items.push(GenericRefItem {
            id: format!("disabled:{}", module.name),
            key: module.name.clone(),
            summary: Some(summary.into()),
            content: None,
            tags: vec!["module".into(), "disabled".into()],
            unit_link: None,
            scheduled: None,
        });
    }

    // Fcontext rules. The rule's own identity (spec, equivalence pair, or
    // raw unparsed text) -- not a Debug dump, which would leak Rust struct
    // syntax into a user-visible row title (round 1 review, item 1).
    for rule in &se.fcontext_rules {
        let text = match rule {
            FcontextRule::Label { spec, .. } | FcontextRule::Unlabel { spec, .. } => spec.clone(),
            FcontextRule::Equivalence {
                subject,
                labeled_like,
                ..
            } => format!("{subject} = {labeled_like}"),
            FcontextRule::Unparsed { raw, .. } => raw.clone(),
        };
        items.push(GenericRefItem {
            id: text.clone(),
            key: text,
            summary: Some("fcontext".into()),
            content: None,
            tags: vec!["fcontext".into()],
            unit_link: None,
            scheduled: None,
        });
    }

    // PAM and audit files. These are `config.files` entries now, so this
    // section points at them rather than restating them: the title is the
    // whole path (item 1.14 -- two profiles named `tuned.conf` read alike
    // as basenames), and the content is not repeated here because the row
    // that can be decided holds it.
    for entry in snap.config.iter().flat_map(|config| &config.files) {
        let tag = match entry.category {
            ConfigCategory::Pam => "pam",
            ConfigCategory::Audit => "audit-rule",
            _ => continue,
        };
        items.push(GenericRefItem {
            id: entry.path.clone(),
            key: entry.path.clone(),
            summary: Some(DECIDED_UNDER_CONFIG_FILES.into()),
            content: None,
            tags: vec![tag.into()],
            unit_link: None,
            scheduled: None,
        });
    }

    items
}

/// Build a complete reference projection from a snapshot.
///
/// Orchestrates all per-section extractors into a single `ReferenceProjection`.
/// `uploads` are the uploads the export proved.
pub fn project_reference(
    snap: &InspectionSnapshot,
    uploads: &VerifiedUploads,
) -> ReferenceProjection {
    ReferenceProjection {
        services: project_ref_services(snap, uploads),
        version_changes: project_ref_version_changes(snap),
        containers: project_ref_containers(snap),
        kernel_boot: project_ref_kernel_boot(snap),
        network: project_ref_network(snap),
        storage: project_ref_storage(snap, uploads),
        scheduled_tasks: project_ref_scheduled_tasks(snap),
        non_rpm_software: project_ref_non_rpm(snap),
        selinux: project_ref_selinux(snap),
        collected: CollectedSections {
            services: snap.units.is_some(),
            containers: snap.containers.is_some(),
            network: snap.network.is_some(),
            storage: snap.storage.is_some(),
            scheduled_tasks: snap.scheduled_tasks.is_some(),
            non_rpm_software: snap.non_rpm_software.is_some(),
            kernel_boot: snap.kernel_boot.is_some(),
            selinux: snap.selinux.as_ref().is_some_and(|s| s.any_read()),
        },
    }
}

#[cfg(test)]
mod tests {
    /// A local module named `name` with a one-line CIL.
    fn local_module(name: &str) -> inspectah_core::types::selinux::LocalModule {
        inspectah_core::types::selinux::LocalModule {
            name: inspectah_core::types::selinux::ModuleName::try_from(name.to_string())
                .expect("a module name"),
            cil: format!("(type {name}_t)\n"),
            redacted: false,
            aggregate: None,
        }
    }

    /// A carried unit from the vendor directory, owned as given.
    fn test_carried_unit(
        name: inspectah_core::types::units::UnitName,
        owning_package: Option<String>,
    ) -> inspectah_core::types::units::CarriedUnit {
        use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
        let fragment = UnitFragment::Vendor {
            file: name.clone(),
            owning_package,
        };
        CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
            .expect("a test unit is carried")
    }

    use super::*;
    use inspectah_core::baseline::BaselineData;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
    use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection, PipPackage};
    use inspectah_core::types::rpm::{RpmSection, VersionChange};
    use inspectah_core::types::scheduled::{
        AtJob, CronJob, GeneratedTimerUnit, ScheduledTaskSection, SystemdTimer,
    };
    use inspectah_core::types::selinux::{
        FcontextFileType, SelinuxContext, SelinuxPortLabel, SelinuxSection,
    };
    use std::collections::HashMap;

    #[test]
    fn test_empty_snapshot_returns_data_unavailable() {
        let snap = InspectionSnapshot {
            rpm: None,
            ..Default::default()
        };

        let result = project_ref_version_changes(&snap);

        assert!(result.downgrades.is_empty());
        assert!(result.upgrades.is_empty());
        assert_eq!(result.empty_reason, Some(EmptyReason::DataUnavailable));
    }

    #[test]
    fn test_baseline_with_no_changes_returns_zero_drift() {
        let snap = InspectionSnapshot {
            rpm: Some(RpmSection {
                version_changes: Vec::new(),
                ..Default::default()
            }),
            baseline: Some(BaselineData {
                image_digest: "sha256:test".to_string(),
                packages: HashMap::new(),
                extracted_at: "2024-01-01T00:00:00Z".to_string(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            }),
            ..Default::default()
        };

        let result = project_ref_version_changes(&snap);

        assert!(result.downgrades.is_empty());
        assert!(result.upgrades.is_empty());
        assert_eq!(result.empty_reason, Some(EmptyReason::ZeroDrift));
    }

    #[test]
    fn test_partition_by_direction() {
        let snap = InspectionSnapshot {
            rpm: Some(RpmSection {
                version_changes: vec![
                    VersionChange {
                        name: "pkg1".to_string(),
                        arch: "x86_64".to_string(),
                        host_version: "2.0".to_string(),
                        base_version: "1.0".to_string(),
                        host_epoch: "0".to_string(),
                        base_epoch: "0".to_string(),
                        direction: VersionChangeDirection::Upgrade,
                    },
                    VersionChange {
                        name: "pkg2".to_string(),
                        arch: "x86_64".to_string(),
                        host_version: "1.0".to_string(),
                        base_version: "2.0".to_string(),
                        host_epoch: "0".to_string(),
                        base_epoch: "0".to_string(),
                        direction: VersionChangeDirection::Downgrade,
                    },
                    VersionChange {
                        name: "pkg3".to_string(),
                        arch: "aarch64".to_string(),
                        host_version: "3.0".to_string(),
                        base_version: "2.5".to_string(),
                        host_epoch: "1".to_string(),
                        base_epoch: "0".to_string(),
                        direction: VersionChangeDirection::Upgrade,
                    },
                ],
                ..Default::default()
            }),
            baseline: Some(BaselineData {
                image_digest: "sha256:test".to_string(),
                packages: HashMap::new(),
                extracted_at: "2024-01-01T00:00:00Z".to_string(),
                release: Default::default(),
                accounts: Default::default(),
                paths: Default::default(),
                installs_weak_deps: true,
                locale: Default::default(),
                selinux: Default::default(),
            }),
            ..Default::default()
        };

        let result = project_ref_version_changes(&snap);

        assert_eq!(result.downgrades.len(), 1);
        assert_eq!(result.upgrades.len(), 2);
        assert_eq!(result.empty_reason, None);

        assert_eq!(result.downgrades[0].name, "pkg2");
        assert_eq!(result.upgrades[0].name, "pkg1");
        assert_eq!(result.upgrades[1].name, "pkg3");
    }

    // ── project_ref_services tests ──────────────────────────────────

    use inspectah_core::types::units::{
        PresetDefault, SystemdDropIn, UnitInventoryEntry, UnitSection, UnitState, UnitStateChange,
    };
    use inspectah_core::types::warnings::Warning;

    #[test]
    fn test_no_services_returns_default() {
        let snap = InspectionSnapshot {
            units: None,
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        assert!(result.divergent.is_empty());
        assert!(result.preset_matched_with_dropins.is_empty());
        assert!(result.preset_unknown_enabled.is_empty());
        assert!(result.preset_unknown_disabled.is_empty());
        assert!(result.standalone_dropins.is_empty());
        assert!(result.omitted.is_empty());
        assert!(result.advisories.is_empty());
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn test_divergent_service_categorized() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "firewalld.service".to_owned().try_into().unwrap(),
                            Some("firewalld".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap(),
                ],
                inventory: vec![UnitInventoryEntry {
                    unit: "firewalld.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                }],
                drop_ins: Vec::new(),
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        assert_eq!(result.divergent.len(), 1);
        assert_eq!(result.divergent[0].unit, "firewalld.service");
        assert_eq!(result.divergent[0].current_state, UnitState::Enabled);
        assert_eq!(
            result.divergent[0].default_state,
            Some(PresetDefault::Disable)
        );
        assert_eq!(result.divergent[0].owning_package, Some("firewalld".into()));
        // firewalld is enabled in the inventory AND in divergent_set, so it should NOT
        // also appear in preset_unknown_enabled.
        assert!(result.preset_unknown_enabled.is_empty());
    }

    #[test]
    fn test_preset_matched_with_dropin_visible() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: Vec::new(),
                inventory: vec![UnitInventoryEntry {
                    unit: "chronyd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: Some(PresetDefault::Enable),
                }],
                drop_ins: vec![SystemdDropIn {
                    unit: "chronyd.service".into(),
                    path: "/etc/systemd/system/chronyd.service.d/override.conf".into(),
                    content: "[Service]\nExecStart=".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        assert_eq!(result.preset_matched_with_dropins.len(), 1);
        assert_eq!(
            result.preset_matched_with_dropins[0].unit,
            "chronyd.service"
        );
        assert_eq!(
            result.preset_matched_with_dropins[0].current_state,
            UnitState::Enabled
        );
        assert_eq!(
            result.preset_matched_with_dropins[0].dropin_contents.len(),
            1
        );
        // Should NOT appear in preset_unknown_enabled since it's matched.
        assert!(result.preset_unknown_enabled.is_empty());
    }

    #[test]
    fn test_preset_matched_without_dropin_suppressed() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: Vec::new(),
                inventory: vec![UnitInventoryEntry {
                    unit: "chronyd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: Some(PresetDefault::Enable),
                }],
                drop_ins: Vec::new(),
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        // No drop-in means matched unit is suppressed entirely.
        assert!(result.preset_matched_with_dropins.is_empty());
        // And it should NOT appear in preset_unknown_enabled either.
        assert!(result.preset_unknown_enabled.is_empty());
    }

    #[test]
    fn test_unknown_enabled_and_disabled_categorized() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: Vec::new(),
                inventory: vec![
                    UnitInventoryEntry {
                        unit: "custom-agent.service"
                            .to_owned()
                            .try_into()
                            .expect("valid unit name"),
                        state: UnitState::Enabled,
                        preset: None,
                    },
                    UnitInventoryEntry {
                        unit: "unused.service"
                            .to_owned()
                            .try_into()
                            .expect("valid unit name"),
                        state: UnitState::Disabled,
                        preset: None,
                    },
                ],
                drop_ins: Vec::new(),
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        assert_eq!(result.preset_unknown_enabled.len(), 1);
        assert_eq!(
            result.preset_unknown_enabled[0].unit,
            "custom-agent.service"
        );
        assert_eq!(
            result.preset_unknown_enabled[0].current_state,
            UnitState::Enabled
        );

        assert_eq!(result.preset_unknown_disabled.len(), 1);
        assert_eq!(result.preset_unknown_disabled[0].unit, "unused.service");
        assert_eq!(
            result.preset_unknown_disabled[0].current_state,
            UnitState::Disabled
        );
    }

    #[test]
    fn test_standalone_dropin_for_uncovered_unit() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: Vec::new(),
                inventory: Vec::new(),
                drop_ins: vec![SystemdDropIn {
                    unit: "phantom.service".into(),
                    path: "/etc/systemd/system/phantom.service.d/10-custom.conf".into(),
                    content: "[Service]\nRestart=always".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        assert_eq!(result.standalone_dropins.len(), 1);
        assert_eq!(result.standalone_dropins[0].unit, "phantom.service");
        assert_eq!(
            result.standalone_dropins[0].path,
            "/etc/systemd/system/phantom.service.d/10-custom.conf"
        );
        assert_eq!(
            result.standalone_dropins[0].content,
            "[Service]\nRestart=always"
        );
    }

    #[test]
    fn test_dropin_folded_into_divergent_item() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "httpd.service".to_owned().try_into().unwrap(),
                            Some("httpd".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap(),
                ],
                inventory: vec![UnitInventoryEntry {
                    unit: "httpd.service"
                        .to_owned()
                        .try_into()
                        .expect("valid unit name"),
                    state: UnitState::Enabled,
                    preset: None,
                }],
                drop_ins: vec![SystemdDropIn {
                    unit: "httpd.service".into(),
                    path: "/etc/systemd/system/httpd.service.d/override.conf".into(),
                    content: "[Service]\nLimitNOFILE=65536".into(),
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        assert_eq!(result.divergent.len(), 1);
        assert_eq!(result.divergent[0].dropin_contents.len(), 1);
        assert_eq!(
            result.divergent[0].dropin_contents[0],
            "[Service]\nLimitNOFILE=65536"
        );
        // Should NOT also appear as standalone.
        assert!(result.standalone_dropins.is_empty());
    }

    #[test]
    fn test_three_way_split() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "firewalld.service".to_owned().try_into().unwrap(),
                            Some("firewalld".into()),
                        ),
                        UnitState::Enabled,
                        Some(PresetDefault::Disable),
                    )
                    .unwrap(),
                ],
                inventory: vec![
                    UnitInventoryEntry {
                        unit: "firewalld.service"
                            .to_owned()
                            .try_into()
                            .expect("valid unit name"),
                        state: UnitState::Enabled,
                        preset: None,
                    },
                    UnitInventoryEntry {
                        unit: "custom.service"
                            .to_owned()
                            .try_into()
                            .expect("valid unit name"),
                        state: UnitState::Enabled,
                        preset: None,
                    },
                    UnitInventoryEntry {
                        unit: "unused.service"
                            .to_owned()
                            .try_into()
                            .expect("valid unit name"),
                        state: UnitState::Disabled,
                        preset: None,
                    },
                ],
                drop_ins: Vec::new(),
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        // firewalld is divergent
        assert_eq!(result.divergent.len(), 1);
        assert_eq!(result.divergent[0].unit, "firewalld.service");
        // custom.service is enabled but not divergent or matched
        assert_eq!(result.preset_unknown_enabled.len(), 1);
        assert_eq!(result.preset_unknown_enabled[0].unit, "custom.service");
        // unused.service is disabled but not divergent or matched
        assert_eq!(result.preset_unknown_disabled.len(), 1);
        assert_eq!(result.preset_unknown_disabled[0].unit, "unused.service");
    }

    #[test]
    fn test_service_warnings_extracted() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: Vec::new(),
                inventory: Vec::new(),
                drop_ins: Vec::new(),
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            warnings: vec![
                Warning {
                    inspector: "units".into(),
                    message: "unit file not found".into(),
                    extra: [("unit".to_string(), serde_json::json!("ghost.service"))]
                        .into_iter()
                        .collect(),
                    ..Default::default()
                },
                Warning {
                    inspector: "network".into(),
                    message: "unrelated warning".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].unit, "ghost.service");
        assert_eq!(result.warnings[0].message, "unit file not found");
    }

    #[test]
    fn test_masked_service_in_divergent() {
        let snap = InspectionSnapshot {
            units: Some(UnitSection {
                state_changes: vec![
                    UnitStateChange::new(
                        test_carried_unit(
                            "cups.service".to_owned().try_into().unwrap(),
                            Some("cups".into()),
                        ),
                        UnitState::Masked,
                        None,
                    )
                    .unwrap(),
                ],
                inventory: Vec::new(),
                drop_ins: Vec::new(),
                mount_findings: Vec::new(),
                manual_links: Vec::new(),
                undetermined_installs: Vec::new(),
                default_target: None,
                enabled_on_any_host: Vec::new(),
            }),
            ..Default::default()
        };

        let result = project_ref_services(&snap, &Default::default());

        assert_eq!(result.divergent.len(), 1);
        assert_eq!(result.divergent[0].current_state, UnitState::Masked);
        assert_eq!(result.divergent[0].default_state, None);
    }

    // ── project_ref_containers tests ────────────────────────────────

    use inspectah_core::types::containers::{
        ComposeFile, ComposeService, ContainerSection, FlatpakApp, QuadletUnit, RunningContainer,
    };

    #[test]
    fn test_no_containers_returns_default() {
        let snap = InspectionSnapshot {
            containers: None,
            ..Default::default()
        };

        let result = project_ref_containers(&snap);

        assert!(result.quadlets.is_empty());
        assert!(result.compose_files.is_empty());
        assert!(result.running_containers.is_empty());
        assert!(result.flatpaks.is_empty());
    }

    #[test]
    fn test_empty_container_section_returns_default() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection::default()),
            ..Default::default()
        };

        let result = project_ref_containers(&snap);

        assert!(result.quadlets.is_empty());
        assert!(result.compose_files.is_empty());
        assert!(result.running_containers.is_empty());
        assert!(result.flatpaks.is_empty());
    }

    #[test]
    fn test_quadlet_extraction() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                quadlet_units: vec![QuadletUnit {
                    name: "myapp.container".into(),
                    image: "quay.io/myorg/myapp:latest".into(),
                    path: "/etc/containers/systemd/myapp.container".into(),
                    content: "[Container]\nImage=quay.io/myorg/myapp:latest".into(),
                    ports: vec!["8080:80".into()],
                    volumes: vec!["/data:/app/data".into()],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_containers(&snap);

        assert_eq!(result.quadlets.len(), 1);
        assert_eq!(result.quadlets[0].name, "myapp.container");
        assert_eq!(result.quadlets[0].image, "quay.io/myorg/myapp:latest");
        assert_eq!(
            result.quadlets[0].path,
            "/etc/containers/systemd/myapp.container"
        );
        assert_eq!(result.quadlets[0].ports, vec!["8080:80"]);
        assert_eq!(result.quadlets[0].volumes, vec!["/data:/app/data"]);
        assert!(!result.quadlets[0].content.is_empty());
    }

    #[test]
    fn test_compose_file_extraction() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                compose_files: vec![ComposeFile {
                    path: "/opt/app/docker-compose.yml".into(),
                    images: vec![
                        ComposeService {
                            service: "web".into(),
                            image: "nginx:latest".into(),
                        },
                        ComposeService {
                            service: "db".into(),
                            image: "postgres:16".into(),
                        },
                    ],
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_containers(&snap);

        assert_eq!(result.compose_files.len(), 1);
        assert_eq!(result.compose_files[0].path, "/opt/app/docker-compose.yml");
        assert_eq!(result.compose_files[0].services.len(), 2);
        assert_eq!(result.compose_files[0].services[0].service, "web");
        assert_eq!(result.compose_files[0].services[1].image, "postgres:16");
        assert!(result.compose_files[0].include);
    }

    #[test]
    fn test_running_container_extraction() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                running_containers: vec![RunningContainer {
                    id: "abc123".into(),
                    name: "my-nginx".into(),
                    image: "nginx:1.25".into(),
                    status: "Up 3 hours".into(),
                    env: vec!["NGINX_PORT=80".into()],
                    mounts: vec![inspectah_core::types::containers::ContainerMount {
                        mount_type: "bind".into(),
                        source: "/host/data".into(),
                        destination: "/data".into(),
                        mode: "rw".into(),
                        rw: true,
                    }],
                    restart_policy: "always".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_containers(&snap);

        assert_eq!(result.running_containers.len(), 1);
        let rc = &result.running_containers[0];
        assert_eq!(rc.id, "abc123");
        assert_eq!(rc.name, "my-nginx");
        assert_eq!(rc.image, "nginx:1.25");
        assert_eq!(rc.status, "Up 3 hours");
        assert_eq!(rc.env, vec!["NGINX_PORT=80"]);
        assert_eq!(rc.restart_policy, "always");
        assert_eq!(rc.mounts.len(), 1);
        assert_eq!(rc.mounts[0].mount_type, "bind");
        assert_eq!(rc.mounts[0].source, "/host/data");
        assert_eq!(rc.mounts[0].destination, "/data");
    }

    #[test]
    fn test_flatpak_extraction() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                flatpak_apps: vec![FlatpakApp {
                    app_id: "org.gnome.Calculator".into(),
                    origin: "flathub".into(),
                    branch: "stable".into(),
                    remote: "flathub".into(),
                    remote_url: "https://dl.flathub.org/repo/".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_containers(&snap);

        assert_eq!(result.flatpaks.len(), 1);
        assert_eq!(result.flatpaks[0].app_id, "org.gnome.Calculator");
        assert_eq!(result.flatpaks[0].origin, "flathub");
        assert_eq!(result.flatpaks[0].branch, "stable");
        assert_eq!(result.flatpaks[0].remote, "flathub");
        assert_eq!(
            result.flatpaks[0].remote_url,
            "https://dl.flathub.org/repo/"
        );
    }

    #[test]
    fn test_all_container_subsections_together() {
        let snap = InspectionSnapshot {
            containers: Some(ContainerSection {
                quadlet_units: vec![QuadletUnit {
                    name: "app.container".into(),
                    image: "img:1".into(),
                    ..Default::default()
                }],
                compose_files: vec![ComposeFile {
                    path: "/compose.yml".into(),
                    ..Default::default()
                }],
                running_containers: vec![RunningContainer {
                    id: "r1".into(),
                    name: "run1".into(),
                    ..Default::default()
                }],
                flatpak_apps: vec![FlatpakApp {
                    app_id: "com.example.App".into(),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let result = project_ref_containers(&snap);

        assert_eq!(result.quadlets.len(), 1);
        assert_eq!(result.compose_files.len(), 1);
        assert_eq!(result.running_containers.len(), 1);
        assert_eq!(result.flatpaks.len(), 1);
    }

    // ── project_ref_kernel_boot tests ───────────────────────────────

    use inspectah_core::locale::{LocaleOutcome, LocaleSettings};
    use inspectah_core::timezone::TimezoneOutcome;
    use inspectah_core::types::kernelboot::{AlternativeEntry, KernelBootSection};

    #[test]
    fn test_no_kernel_boot_returns_default() {
        let snap = InspectionSnapshot {
            kernel_boot: None,
            ..Default::default()
        };

        let result = project_ref_kernel_boot(&snap);

        assert!(result.cmdline.is_none());
        assert!(result.tuned_active.is_none());
        assert!(result.locale.is_none());
        assert!(result.timezone.is_none());
        assert!(result.customizations_from_config.is_empty());
        assert!(result.alternatives.is_empty());
    }

    /// A deliberate consequence of building the pointer rows before the
    /// `kernel_boot` early return: the files exist in `config.files`
    /// whether or not the kernel/boot inspector ran, so the section
    /// still points at them on a source system where it is not
    /// applicable. The rows are truthful, but it does mean an empty
    /// Kernel & Boot section is no longer a proxy for "the inspector
    /// did not run".
    #[test]
    fn test_pointer_rows_survive_an_absent_kernel_boot_section() {
        let snap = InspectionSnapshot {
            kernel_boot: None,
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path: "/etc/modprobe.d/myapp.conf".into(),
                    category: ConfigCategory::KernelModule,
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let result = project_ref_kernel_boot(&snap);

        assert!(result.cmdline.is_none(), "nothing the inspector owns");
        assert_eq!(result.customizations_from_config.len(), 1);
        assert_eq!(
            result.customizations_from_config[0].path,
            "/etc/modprobe.d/myapp.conf"
        );
    }

    #[test]
    fn test_empty_kernel_boot_returns_none_strings() {
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection::default()),
            ..Default::default()
        };

        let result = project_ref_kernel_boot(&snap);

        // Empty strings become None
        assert!(result.cmdline.is_none());
        assert!(result.tuned_active.is_none());
    }

    #[test]
    fn test_cmdline_preserved_untruncated() {
        let long_cmdline = "BOOT_IMAGE=(hd0,msdos1)/vmlinuz root=/dev/mapper/rhel-root ro crashkernel=auto \
             rd.lvm.lv=rhel/root rd.lvm.lv=rhel/swap rhgb quiet net.ifnames=0 biosdevname=0";
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                cmdline: long_cmdline.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_kernel_boot(&snap);

        assert_eq!(result.cmdline.as_deref(), Some(long_cmdline));
    }

    /// The kernel/boot section points at the `config.files` entries
    /// whose category says they are its subject matter. It reads the
    /// walker's category rather than re-testing the path, so the set
    /// cannot drift from what the walker decided.
    ///
    /// The last two fixture entries are the whole point: every other
    /// entry has a path and a category that agree, so a path-prefix
    /// filter returns the same answer for them and the test proves
    /// nothing about which question is being asked. Substituting the
    /// brief's five prefixes for `KERNEL_BOOT_CONFIG_CATEGORIES` must
    /// fail both of the assertions below.
    ///
    /// The two tests this replaces read `non_default_modules` and the
    /// four `ConfigSnippet` lists, which were the second copies.
    #[test]
    fn test_customizations_come_from_config_by_category() {
        let entry = |path: &str, category: ConfigCategory| ConfigFileEntry {
            path: path.into(),
            category,
            disposition: Disposition::included(),
            ..Default::default()
        };
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection::default()),
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    entry(
                        "/etc/modules-load.d/br_netfilter.conf",
                        ConfigCategory::KernelModule,
                    ),
                    entry(
                        "/etc/modprobe.d/blacklist.conf",
                        ConfigCategory::KernelModule,
                    ),
                    entry("/etc/dracut.conf.d/custom.conf", ConfigCategory::Initramfs),
                    entry("/etc/sysctl.d/99-custom.conf", ConfigCategory::Sysctl),
                    entry("/etc/tuned/myprofile/tuned.conf", ConfigCategory::Tuned),
                    entry("/etc/pam.d/sshd", ConfigCategory::Pam),
                    entry("/etc/httpd/conf/httpd.conf", ConfigCategory::Other),
                    // The two cases where path and category disagree, and
                    // the only two that can tell the filters apart.
                    // `/etc/sysctl.conf` is a sysctl source the walker
                    // matches exactly, not by the `/etc/sysctl.d/` prefix.
                    entry("/etc/sysctl.conf", ConfigCategory::Sysctl),
                    // A path under a kernel directory that the walker did
                    // *not* classify as kernel configuration. Only the
                    // walker knows why; this surface takes its answer.
                    entry("/etc/modprobe.d/not-ours.conf", ConfigCategory::Other),
                ],
            }),
            ..Default::default()
        };

        let result = project_ref_kernel_boot(&snap);

        let paths: Vec<&str> = result
            .customizations_from_config
            .iter()
            .map(|c| c.path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![
                "/etc/modules-load.d/br_netfilter.conf",
                "/etc/modprobe.d/blacklist.conf",
                "/etc/dracut.conf.d/custom.conf",
                "/etc/sysctl.d/99-custom.conf",
                "/etc/tuned/myprofile/tuned.conf",
                "/etc/sysctl.conf",
            ],
            "a PAM file and an uncategorized one are not kernel/boot subject matter"
        );
        assert!(
            paths.contains(&"/etc/sysctl.conf"),
            "right category, wrong prefix: a path filter on /etc/sysctl.d/ \
             would drop a real sysctl source"
        );
        assert!(
            !paths.contains(&"/etc/modprobe.d/not-ours.conf"),
            "right prefix, wrong category: re-asking the path would \
             overrule the walker, which is the classification's owner"
        );
    }

    #[test]
    fn test_locale_timezone_alternatives() {
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                locale: Some(LocaleSettings::parse("LANG=en_US.UTF-8\n")),
                timezone: Some("America/New_York".into()),
                alternatives: vec![AlternativeEntry {
                    name: "python3".into(),
                    path: "/usr/bin/python3.11".into(),
                    status: "auto".into(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_kernel_boot(&snap);

        // No baseline says the base already has it, so the image gets it.
        assert_eq!(
            result.locale,
            Some(RefLocale::Export(LocaleOutcome::Write {
                written: LocaleSettings::parse("LANG=en_US.UTF-8\n"),
                refused: LocaleSettings::default(),
            }))
        );
        assert_eq!(
            result.timezone,
            Some(RefTimezone::Export(TimezoneOutcome::Link(
                "America/New_York".into()
            )))
        );
        assert_eq!(result.alternatives.len(), 1);
        assert_eq!(result.alternatives[0].name, "python3");
        assert_eq!(result.alternatives[0].path, "/usr/bin/python3.11");
        assert_eq!(result.alternatives[0].status, "auto");
    }

    #[test]
    fn test_full_kernel_boot_roundtrip() {
        let snap = InspectionSnapshot {
            kernel_boot: Some(KernelBootSection {
                cmdline: "quiet crashkernel=auto".into(),
                tuned_active: "virtual-guest".into(),
                locale: Some(LocaleSettings::parse("LANG=C.UTF-8\n")),
                timezone: Some("UTC".into()),
                alternatives: vec![AlternativeEntry {
                    name: "java".into(),
                    path: "/usr/lib/jvm/java-17".into(),
                    status: "manual".into(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_kernel_boot(&snap);

        assert_eq!(result.cmdline.as_deref(), Some("quiet crashkernel=auto"));
        assert_eq!(result.tuned_active.as_deref(), Some("virtual-guest"));
        assert_eq!(
            result.locale,
            Some(RefLocale::Export(LocaleOutcome::Write {
                written: LocaleSettings::parse("LANG=C.UTF-8\n"),
                refused: LocaleSettings::default(),
            }))
        );
        assert_eq!(
            result.timezone,
            Some(RefTimezone::MatchesBase("UTC".into()))
        );
        assert!(result.customizations_from_config.is_empty());
        assert_eq!(result.alternatives.len(), 1);
        assert_eq!(result.alternatives[0].status, "manual");
    }

    // ── project_ref_network tests ──────────────────────────────────

    use inspectah_core::types::network::{
        FirewallDirectRule, FirewallZone, NMConnection, NetworkSection, ProxyEntry, StaticRouteFile,
    };

    #[test]
    fn test_no_network_returns_default() {
        let snap = InspectionSnapshot {
            network: None,
            ..Default::default()
        };

        let result = project_ref_network(&snap);

        assert!(result.connections.is_empty());
        assert!(result.firewall_zones.is_empty());
        assert!(result.firewall_direct_rules.is_empty());
        assert!(result.static_routes.is_empty());
        assert!(result.ip_routes.is_empty());
        assert!(result.ip_rules.is_empty());
        assert!(result.resolv_provenance.is_empty());
        assert!(result.hosts_additions.is_empty());
        assert!(result.proxy_env.is_empty());
    }

    #[test]
    fn test_empty_network_returns_default() {
        let snap = InspectionSnapshot {
            network: Some(NetworkSection::default()),
            ..Default::default()
        };

        let result = project_ref_network(&snap);

        assert!(result.connections.is_empty());
        assert!(result.firewall_zones.is_empty());
        assert!(result.firewall_direct_rules.is_empty());
        assert!(result.static_routes.is_empty());
        assert!(result.ip_routes.is_empty());
        assert!(result.ip_rules.is_empty());
        assert!(result.resolv_provenance.is_empty());
        assert!(result.hosts_additions.is_empty());
        assert!(result.proxy_env.is_empty());
    }

    #[test]
    fn test_nm_connections_extracted() {
        let snap = InspectionSnapshot {
            network: Some(NetworkSection {
                connections: vec![NMConnection {
                    name: "eth0".into(),
                    conn_type: "802-3-ethernet".into(),
                    method: "auto".into(),
                    path: "/etc/NetworkManager/system-connections/eth0.nmconnection".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_network(&snap);

        assert_eq!(result.connections.len(), 1);
        assert_eq!(result.connections[0].name, "eth0");
        assert_eq!(result.connections[0].conn_type, "802-3-ethernet");
        assert_eq!(result.connections[0].method, "auto");
        assert_eq!(
            result.connections[0].path,
            "/etc/NetworkManager/system-connections/eth0.nmconnection"
        );
    }

    #[test]
    fn test_firewall_zones_extracted() {
        let snap = InspectionSnapshot {
            network: Some(NetworkSection {
                firewall_zones: vec![FirewallZone {
                    name: "public".into(),
                    path: "/etc/firewalld/zones/public.xml".into(),
                    content: "<zone>...</zone>".into(),
                    services: vec!["ssh".into(), "http".into()],
                    ports: vec!["8080/tcp".into()],
                    rich_rules: vec!["rule family=ipv4 accept".into()],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_network(&snap);

        assert_eq!(result.firewall_zones.len(), 1);
        assert_eq!(result.firewall_zones[0].name, "public");
        assert_eq!(
            result.firewall_zones[0].path,
            "/etc/firewalld/zones/public.xml"
        );
        assert_eq!(result.firewall_zones[0].services, vec!["ssh", "http"]);
        assert_eq!(result.firewall_zones[0].ports, vec!["8080/tcp"]);
        assert_eq!(
            result.firewall_zones[0].rich_rules,
            vec!["rule family=ipv4 accept"]
        );
    }

    #[test]
    fn test_firewall_direct_rules_extracted() {
        let snap = InspectionSnapshot {
            network: Some(NetworkSection {
                firewall_direct_rules: vec![FirewallDirectRule {
                    ipv: "ipv4".into(),
                    table: "filter".into(),
                    chain: "INPUT".into(),
                    priority: "0".into(),
                    args: "-p tcp --dport 443 -j ACCEPT".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_network(&snap);

        assert_eq!(result.firewall_direct_rules.len(), 1);
        assert_eq!(result.firewall_direct_rules[0].ipv, "ipv4");
        assert_eq!(result.firewall_direct_rules[0].table, "filter");
        assert_eq!(result.firewall_direct_rules[0].chain, "INPUT");
        assert_eq!(result.firewall_direct_rules[0].priority, "0");
        assert_eq!(
            result.firewall_direct_rules[0].args,
            "-p tcp --dport 443 -j ACCEPT"
        );
    }

    #[test]
    fn test_static_routes_and_scalars() {
        let snap = InspectionSnapshot {
            network: Some(NetworkSection {
                static_routes: vec![StaticRouteFile {
                    path: "/etc/sysconfig/network-scripts/route-eth0".into(),
                    name: "eth0".into(),
                }],
                ip_routes: vec!["10.0.0.0/8 via 192.168.1.1".into()],
                ip_rules: vec!["from 10.0.0.0/8 lookup custom".into()],
                resolv_provenance: "NetworkManager".into(),
                hosts_additions: vec!["192.168.1.100 myhost".into()],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_network(&snap);

        assert_eq!(result.static_routes.len(), 1);
        assert_eq!(
            result.static_routes[0].path,
            "/etc/sysconfig/network-scripts/route-eth0"
        );
        assert_eq!(result.static_routes[0].name, "eth0");
        assert_eq!(result.ip_routes, vec!["10.0.0.0/8 via 192.168.1.1"]);
        assert_eq!(result.ip_rules, vec!["from 10.0.0.0/8 lookup custom"]);
        assert_eq!(result.resolv_provenance, "NetworkManager");
        assert_eq!(result.hosts_additions, vec!["192.168.1.100 myhost"]);
    }

    #[test]
    fn test_proxy_env_extracted() {
        let snap = InspectionSnapshot {
            network: Some(NetworkSection {
                proxy: vec![ProxyEntry {
                    source: "/etc/profile.d/proxy.sh".into(),
                    line: "export HTTP_PROXY=http://proxy:3128".into(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_network(&snap);

        assert_eq!(result.proxy_env.len(), 1);
        assert_eq!(result.proxy_env[0].source, "/etc/profile.d/proxy.sh");
        assert_eq!(
            result.proxy_env[0].line,
            "export HTTP_PROXY=http://proxy:3128"
        );
    }

    #[test]
    fn test_full_network_roundtrip() {
        let snap = InspectionSnapshot {
            network: Some(NetworkSection {
                connections: vec![NMConnection {
                    name: "bond0".into(),
                    conn_type: "bond".into(),
                    method: "manual".into(),
                    path: "/etc/NetworkManager/system-connections/bond0.nmconnection".into(),
                    ..Default::default()
                }],
                firewall_zones: vec![FirewallZone {
                    name: "internal".into(),
                    path: "/etc/firewalld/zones/internal.xml".into(),
                    content: "<zone>internal</zone>".into(),
                    services: vec!["dns".into()],
                    ports: Vec::new(),
                    rich_rules: Vec::new(),
                    ..Default::default()
                }],
                firewall_direct_rules: vec![FirewallDirectRule {
                    ipv: "ipv6".into(),
                    table: "mangle".into(),
                    chain: "PREROUTING".into(),
                    priority: "1".into(),
                    args: "-j MARK --set-mark 1".into(),
                    ..Default::default()
                }],
                static_routes: vec![StaticRouteFile {
                    path: "/etc/sysconfig/network-scripts/route-bond0".into(),
                    name: "bond0".into(),
                }],
                ip_routes: vec!["default via 10.0.0.1".into()],
                ip_rules: vec!["from all lookup main".into()],
                resolv_provenance: "systemd-resolved".into(),
                hosts_additions: vec!["10.0.0.5 dbserver".into()],
                proxy: vec![ProxyEntry {
                    source: "/etc/environment".into(),
                    line: "HTTPS_PROXY=http://proxy:3128".into(),
                }],
            }),
            ..Default::default()
        };

        let result = project_ref_network(&snap);

        assert_eq!(result.connections.len(), 1);
        assert_eq!(result.connections[0].name, "bond0");
        assert_eq!(result.firewall_zones.len(), 1);
        assert_eq!(result.firewall_zones[0].services, vec!["dns"]);
        assert_eq!(result.firewall_direct_rules.len(), 1);
        assert_eq!(result.firewall_direct_rules[0].table, "mangle");
        assert_eq!(result.static_routes.len(), 1);
        assert_eq!(result.ip_routes.len(), 1);
        assert_eq!(result.ip_rules.len(), 1);
        assert_eq!(result.resolv_provenance, "systemd-resolved");
        assert_eq!(result.hosts_additions.len(), 1);
        assert_eq!(result.proxy_env.len(), 1);
    }

    // ── project_ref_storage tests ──────────────────────────────────

    use inspectah_core::accounts::account_ref;
    use inspectah_core::types::ownership::{Mode, Ownership};
    use inspectah_core::types::storage::{
        CredentialRef, FstabEntry, LvmVolume, MountPoint, StorageSection, VarDirectory,
    };

    #[test]
    fn test_no_storage_returns_default() {
        let snap = InspectionSnapshot {
            storage: None,
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert!(result.fstab_entries.is_empty());
        assert!(result.mount_points.is_empty());
        assert!(result.lvm_volumes.is_empty());
        assert!(result.var_directories.is_empty());
        assert!(result.credential_refs.is_empty());
    }

    #[test]
    fn test_empty_storage_returns_default() {
        let snap = InspectionSnapshot {
            storage: Some(StorageSection::default()),
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert!(result.fstab_entries.is_empty());
        assert!(result.mount_points.is_empty());
        assert!(result.lvm_volumes.is_empty());
        assert!(result.var_directories.is_empty());
        assert!(result.credential_refs.is_empty());
    }

    #[test]
    fn test_fstab_entries_extracted() {
        let snap = InspectionSnapshot {
            storage: Some(StorageSection {
                fstab_entries: vec![FstabEntry {
                    device: "/dev/sda1".into(),
                    mount_point: "/boot".into(),
                    fstype: "xfs".into(),
                    options: "defaults".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert_eq!(result.fstab_entries.len(), 1);
        assert_eq!(result.fstab_entries[0].device, "/dev/sda1");
        assert_eq!(result.fstab_entries[0].mount_point, "/boot");
        assert_eq!(result.fstab_entries[0].fstype, "xfs");
        assert_eq!(result.fstab_entries[0].options, "defaults");
        assert!(result.fstab_entries[0].include);
        assert!(!result.fstab_entries[0].locked);
        assert!(result.fstab_entries[0].attention_reason.is_none());
    }

    #[test]
    fn test_fstab_informational_entry_offers_no_decision() {
        let snap = InspectionSnapshot {
            storage: Some(StorageSection {
                fstab_entries: vec![FstabEntry {
                    device: "/dev/sda1".into(),
                    mount_point: "/boot".into(),
                    fstype: "xfs".into(),
                    options: "defaults".into(),
                    disposition: Disposition::informational(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert_eq!(result.fstab_entries.len(), 1);
        assert!(!result.fstab_entries[0].include);
        assert!(!result.fstab_entries[0].locked);
        assert!(result.fstab_entries[0].attention_reason.is_none());
    }

    #[test]
    fn test_mount_points_extracted() {
        let snap = InspectionSnapshot {
            storage: Some(StorageSection {
                mount_points: vec![MountPoint {
                    target: "/var/log".into(),
                    source: "/dev/mapper/rhel-var_log".into(),
                    fstype: "xfs".into(),
                    options: "rw,relatime".into(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert_eq!(result.mount_points.len(), 1);
        assert_eq!(result.mount_points[0].target, "/var/log");
        assert_eq!(result.mount_points[0].source, "/dev/mapper/rhel-var_log");
        assert_eq!(result.mount_points[0].fstype, "xfs");
        assert_eq!(result.mount_points[0].options, "rw,relatime");
    }

    #[test]
    fn test_lvm_volumes_extracted() {
        let snap = InspectionSnapshot {
            storage: Some(StorageSection {
                lvm_info: vec![LvmVolume {
                    vg_name: "rhel".into(),
                    lv_name: "root".into(),
                    lv_size: "50G".into(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert_eq!(result.lvm_volumes.len(), 1);
        assert_eq!(result.lvm_volumes[0].vg_name, "rhel");
        assert_eq!(result.lvm_volumes[0].lv_name, "root");
        assert_eq!(result.lvm_volumes[0].lv_size, "50G");
    }

    #[test]
    fn test_var_directories_extracted() {
        let snap = InspectionSnapshot {
            storage: Some(StorageSection {
                var_directories: vec![VarDirectory {
                    path: "/var/lib/pgsql".into(),
                    ownership: Ownership::Recorded {
                        owner: account_ref(26, Some("postgres".into())),
                        group: account_ref(26, Some("postgres".into())),
                        mode: Mode::new(0o700).expect("valid mode"),
                    },
                    backing: None,
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert_eq!(result.var_directories.len(), 1);
        assert_eq!(result.var_directories[0].path, "/var/lib/pgsql");
        assert_eq!(
            result.var_directories[0].ownership,
            snap.storage.as_ref().expect("storage").var_directories[0].ownership
        );
    }

    #[test]
    fn test_credential_refs_extracted() {
        let snap = InspectionSnapshot {
            storage: Some(StorageSection {
                credential_refs: vec![CredentialRef {
                    credential_path: "/etc/fstab.d/creds".into(),
                    mount_point: "/mnt/secure".into(),
                    source: "fstab".into(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert_eq!(result.credential_refs.len(), 1);
        assert_eq!(
            result.credential_refs[0].credential_path,
            "/etc/fstab.d/creds"
        );
        assert_eq!(result.credential_refs[0].mount_point, "/mnt/secure");
        assert_eq!(result.credential_refs[0].source, "fstab");
    }

    #[test]
    fn test_full_storage_roundtrip() {
        let snap = InspectionSnapshot {
            storage: Some(StorageSection {
                fstab_entries: vec![
                    FstabEntry {
                        device: "/dev/mapper/rhel-root".into(),
                        mount_point: "/".into(),
                        fstype: "xfs".into(),
                        options: "defaults".into(),
                        ..Default::default()
                    },
                    FstabEntry {
                        device: "UUID=abcd-1234".into(),
                        mount_point: "/boot/efi".into(),
                        fstype: "vfat".into(),
                        options: "umask=0077".into(),
                        ..Default::default()
                    },
                ],
                mount_points: vec![MountPoint {
                    target: "/".into(),
                    source: "/dev/mapper/rhel-root".into(),
                    fstype: "xfs".into(),
                    options: "rw,seclabel,relatime".into(),
                }],
                lvm_info: vec![LvmVolume {
                    vg_name: "rhel".into(),
                    lv_name: "swap".into(),
                    lv_size: "4G".into(),
                }],
                var_directories: vec![VarDirectory {
                    path: "/var/log".into(),
                    ownership: Ownership::Unknown {
                        reason: "not read".into(),
                    },
                    backing: None,
                }],
                credential_refs: vec![CredentialRef {
                    credential_path: "/etc/cifs-creds".into(),
                    mount_point: "/mnt/share".into(),
                    source: "fstab".into(),
                }],
                unbacked_var_advisory: None,
            }),
            ..Default::default()
        };

        let result = project_ref_storage(&snap, &Default::default());

        assert_eq!(result.fstab_entries.len(), 2);
        assert_eq!(result.fstab_entries[1].device, "UUID=abcd-1234");
        assert_eq!(result.mount_points.len(), 1);
        assert_eq!(result.mount_points[0].options, "rw,seclabel,relatime");
        assert_eq!(result.lvm_volumes.len(), 1);
        assert_eq!(result.lvm_volumes[0].lv_name, "swap");
        assert_eq!(result.var_directories.len(), 1);
        assert_eq!(result.var_directories[0].path, "/var/log");
        assert_eq!(result.credential_refs.len(), 1);
        assert_eq!(result.credential_refs[0].credential_path, "/etc/cifs-creds");
    }

    // ── project_ref_scheduled_tasks tests ──────────────────────────

    #[test]
    fn test_no_scheduled_tasks_returns_empty() {
        let snap = InspectionSnapshot {
            scheduled_tasks: None,
            ..Default::default()
        };

        let result = project_ref_scheduled_tasks(&snap);
        assert!(result.is_empty());
    }

    #[test]
    fn test_empty_scheduled_tasks_returns_empty() {
        let snap = InspectionSnapshot {
            scheduled_tasks: Some(ScheduledTaskSection::default()),
            ..Default::default()
        };

        let result = project_ref_scheduled_tasks(&snap);
        assert!(result.is_empty());
    }

    #[test]
    fn test_cron_jobs_mapped() {
        let snap = InspectionSnapshot {
            scheduled_tasks: Some(ScheduledTaskSection {
                cron_jobs: vec![CronJob {
                    path: "/etc/cron.d/backup".into(),
                    source: "file".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_scheduled_tasks(&snap);

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "/etc/cron.d/backup");
        assert_eq!(result[0].key, "backup");
        assert_eq!(result[0].summary, Some("file".into()));
        assert_eq!(result[0].tags, vec!["cron", "/etc/cron.d/backup"]);
    }

    #[test]
    fn test_systemd_timers_mapped() {
        let snap = InspectionSnapshot {
            scheduled_tasks: Some(ScheduledTaskSection {
                systemd_timers: vec![SystemdTimer {
                    name: "logrotate.timer".into(),
                    on_calendar: "daily".into(),
                    exec_start: "/usr/sbin/logrotate".into(),
                    description: "Rotate logs daily".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_scheduled_tasks(&snap);

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "logrotate.timer");
        assert_eq!(result[0].key, "logrotate.timer");
        assert_eq!(result[0].summary, Some("daily".into()));
        assert!(
            result[0]
                .content
                .as_ref()
                .unwrap()
                .contains("Rotate logs daily")
        );
        assert!(
            result[0]
                .content
                .as_ref()
                .unwrap()
                .contains("/usr/sbin/logrotate")
        );
        assert_eq!(result[0].tags, vec!["timer"]);
    }

    #[test]
    fn test_at_jobs_mapped() {
        let snap = InspectionSnapshot {
            scheduled_tasks: Some(ScheduledTaskSection {
                at_jobs: vec![AtJob {
                    file: "at-job-42".into(),
                    command: "/usr/local/bin/cleanup".into(),
                    user: "root".into(),
                    working_dir: "/tmp".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_scheduled_tasks(&snap);

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "at-job-42");
        assert_eq!(result[0].key, "at-job-42");
        assert_eq!(
            result[0].summary,
            Some("root: /usr/local/bin/cleanup".into())
        );
        assert_eq!(result[0].content, Some("/tmp".into()));
        assert_eq!(result[0].tags, vec!["at"]);
    }

    #[test]
    fn test_generated_timer_units_mapped() {
        let snap = InspectionSnapshot {
            scheduled_tasks: Some(ScheduledTaskSection {
                generated_timer_units: vec![GeneratedTimerUnit {
                    name: "backup.timer".into(),
                    cron_expr: "0 2 * * *".into(),
                    source_path: "/etc/cron.d/backup".into(),
                    command: "/usr/local/bin/backup.sh".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_scheduled_tasks(&snap);

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "backup.timer");
        assert_eq!(result[0].key, "backup.timer");
        assert_eq!(result[0].summary, Some("0 2 * * *".into()));
        assert!(
            result[0]
                .content
                .as_ref()
                .unwrap()
                .contains("/etc/cron.d/backup")
        );
        assert!(
            result[0]
                .content
                .as_ref()
                .unwrap()
                .contains("/usr/local/bin/backup.sh")
        );
        assert_eq!(result[0].tags, vec!["generated-timer"]);
    }

    #[test]
    fn test_mixed_scheduled_tasks() {
        let snap = InspectionSnapshot {
            scheduled_tasks: Some(ScheduledTaskSection {
                cron_jobs: vec![CronJob {
                    path: "/etc/cron.d/backup".into(),
                    source: "file".into(),
                    ..Default::default()
                }],
                systemd_timers: vec![SystemdTimer {
                    name: "logrotate.timer".into(),
                    on_calendar: "daily".into(),
                    ..Default::default()
                }],
                at_jobs: vec![AtJob {
                    file: "at-42".into(),
                    command: "echo hello".into(),
                    user: "root".into(),
                    ..Default::default()
                }],
                generated_timer_units: vec![GeneratedTimerUnit {
                    name: "gen.timer".into(),
                    cron_expr: "*/5 * * * *".into(),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let result = project_ref_scheduled_tasks(&snap);
        assert_eq!(result.len(), 4);
        assert_eq!(result[0].tags, vec!["cron", "/etc/cron.d/backup"]);
        assert_eq!(result[1].tags, vec!["timer"]);
        assert_eq!(result[2].tags, vec!["at"]);
        assert_eq!(result[3].tags, vec!["generated-timer"]);
    }

    // ── project_ref_non_rpm tests ──────────────────────────────────

    #[test]
    fn test_no_non_rpm_returns_empty() {
        let snap = InspectionSnapshot {
            non_rpm_software: None,
            ..Default::default()
        };

        let result = project_ref_non_rpm(&snap);
        assert!(result.is_empty());
    }

    #[test]
    fn test_non_rpm_items_mapped() {
        let snap = InspectionSnapshot {
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "custom-app".into(),
                    path: "/opt/app/bin".into(),
                    method: "binary".into(),
                    confidence: "high".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_non_rpm(&snap);

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "custom-app");
        assert_eq!(result[0].key, "custom-app");
        assert_eq!(result[0].summary, Some("binary (high)".into()));
        assert_eq!(result[0].content, Some("/opt/app/bin".into()));
        assert_eq!(result[0].tags, vec!["non-rpm"]); // no lang set, so just non-rpm
    }

    #[test]
    fn test_non_rpm_with_pip_packages() {
        let snap = InspectionSnapshot {
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "venv".into(),
                    path: "/opt/venv".into(),
                    method: "virtualenv".into(),
                    confidence: "high".into(),
                    packages: vec![
                        PipPackage {
                            name: "requests".into(),
                            version: "2.28.0".into(),
                            pinned: false,
                        },
                        PipPackage {
                            name: "flask".into(),
                            version: "".into(),
                            pinned: false,
                        },
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_non_rpm(&snap);

        assert_eq!(result.len(), 1);
        let content = result[0].content.as_ref().unwrap();
        assert!(content.contains("/opt/venv"));
        assert!(content.contains("requests==2.28.0"));
        assert!(content.contains("flask"));
    }

    #[test]
    fn test_non_rpm_env_files_mapped() {
        let snap = InspectionSnapshot {
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![],
                env_files: vec![ConfigFileEntry {
                    path: "/etc/sysconfig/myapp".into(),
                    kind: ConfigFileKind::Unowned,
                    content: "KEY=value".into(),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };

        let result = project_ref_non_rpm(&snap);

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, "/etc/sysconfig/myapp");
        assert_eq!(result[0].key, "myapp");
        assert_eq!(result[0].summary, Some("unowned".into()));
        assert_eq!(result[0].content, Some("KEY=value".into()));
        assert_eq!(result[0].tags, vec!["env-file", "/etc/sysconfig/myapp"]);
    }

    // ── project_ref_selinux tests ──────────────────────────────────

    #[test]
    fn test_no_selinux_returns_empty() {
        let snap = InspectionSnapshot {
            selinux: None,
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);
        assert!(result.is_empty());
    }

    #[test]
    fn test_selinux_mode_and_fips() {
        let snap = InspectionSnapshot {
            selinux: Some(SelinuxSection {
                mode: inspectah_core::types::selinux::SelinuxModes::Host(
                    inspectah_core::types::selinux::HostSelinuxMode {
                        configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
                        ..Default::default()
                    },
                ),
                fips_mode: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);

        // mode + fips = 2 items
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].id, "selinux_mode");
        assert_eq!(result[0].key, "SELinux mode");
        assert_eq!(result[0].summary, Some("enforcing".into()));
        assert_eq!(result[1].id, "fips_mode");
        assert_eq!(result[1].summary, Some("enabled".into()));
    }

    #[test]
    fn test_selinux_fips_disabled() {
        let snap = InspectionSnapshot {
            selinux: Some(SelinuxSection {
                mode: inspectah_core::types::selinux::SelinuxModes::Host(
                    inspectah_core::types::selinux::HostSelinuxMode {
                        configured: Some(inspectah_core::types::selinux::SelinuxMode::Permissive),
                        ..Default::default()
                    },
                ),
                fips_mode: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);

        let fips = result.iter().find(|i| i.id == "fips_mode").unwrap();
        assert_eq!(fips.summary, Some("disabled".into()));
    }

    /// A fleet none of whose hosts had a SELinux section still has one,
    /// naming its hosts; nothing in it was read, so it projects as a
    /// section not collected: no FIPS or mode row, never "disabled".
    #[test]
    fn an_unread_fleet_projects_as_not_collected() {
        use inspectah_core::aggregate::merge::{ClassPaths, merge_selinux_sections};
        let hostnames = ["a".to_string(), "b".to_string()];
        let snap = InspectionSnapshot {
            selinux: merge_selinux_sections(
                vec![None, None],
                2,
                &hostnames,
                &ClassPaths::default(),
            ),
            ..Default::default()
        };
        assert!(snap.selinux.is_some(), "the merge keeps the hosts");

        let result = project_reference(&snap, &Default::default());

        assert!(result.selinux.is_empty(), "{:?}", result.selinux);
        assert!(!result.collected.selinux);
    }

    #[test]
    fn test_selinux_port_labels() {
        let snap = InspectionSnapshot {
            selinux: Some(SelinuxSection {
                port_labels: vec![SelinuxPortLabel {
                    protocol: "tcp".into(),
                    port: "8080".into(),
                    label_type: "http_port_t".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);

        let port = result.iter().find(|i| i.id == "tcp/8080").unwrap();
        assert_eq!(port.key, "tcp/8080");
        assert_eq!(port.summary, Some("http_port_t".into()));
        assert_eq!(port.tags, vec!["port-label"]);
    }

    /// A fleet boolean set differently is one row naming both sides, and
    /// a disabled module is its own row, apart from the active ones.
    #[test]
    fn test_selinux_conflicts_and_disabled_modules() {
        use inspectah_core::types::selinux::{DisabledModule, SelinuxBooleanConflict};
        let snap = InspectionSnapshot {
            selinux: Some(SelinuxSection {
                custom_modules: vec![local_module("other")],
                disabled_modules: vec![
                    DisabledModule {
                        name: "apache".into(),
                        origin: ModuleOrigin::Packaged,
                    },
                    DisabledModule {
                        name: "myapp".into(),
                        origin: ModuleOrigin::Local,
                    },
                ],
                boolean_conflicts: vec![SelinuxBooleanConflict {
                    name: "httpd_can_network_connect".into(),
                    on_hosts: vec!["host-a".into()],
                    off_hosts: vec!["host-b".into(), "host-c".into()],
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);

        let rows: Vec<(&str, Option<&str>, Vec<&str>)> = result
            .iter()
            .filter(|i| i.tags.iter().any(|t| t == "module" || t == "boolean"))
            .map(|i| {
                (
                    i.id.as_str(),
                    i.summary.as_deref(),
                    i.tags.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "httpd_can_network_connect",
                    Some("set differently: on on host-a; off on host-b, host-c"),
                    vec!["boolean", "conflict"],
                ),
                ("other", Some("custom module"), vec!["module"]),
                (
                    "disabled:apache",
                    Some("disabled"),
                    vec!["module", "disabled"]
                ),
                (
                    "disabled:myapp",
                    Some("custom module, disabled"),
                    vec!["module", "disabled"],
                ),
            ]
        );
    }

    #[test]
    fn test_selinux_boolean_overrides() {
        let snap = InspectionSnapshot {
            selinux: Some(SelinuxSection {
                boolean_overrides: vec![inspectah_core::types::selinux::SelinuxBoolean {
                    name: "httpd_can_network_connect".into(),
                    value: true,
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);

        let bool_item = result
            .iter()
            .find(|i| i.id == "httpd_can_network_connect")
            .unwrap();
        assert_eq!(bool_item.tags, vec!["boolean"]);
        assert_eq!(bool_item.summary.as_deref(), Some("on"));
    }

    #[test]
    fn test_selinux_custom_modules() {
        let snap = InspectionSnapshot {
            selinux: Some(SelinuxSection {
                custom_modules: vec![local_module("myapp")],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);

        let module = result.iter().find(|i| i.id == "myapp").unwrap();
        assert_eq!(module.summary, Some("custom module".into()));
        assert_eq!(module.tags, vec!["module"]);
    }

    #[test]
    fn test_selinux_fcontext_rules_key_is_not_debug_syntax() {
        // `GenericRefItem.key` becomes a user-visible row title (round 1
        // review, item 1) -- it must be the rule's own identity, not a
        // `{:?}` dump of the Rust struct.
        let snap = InspectionSnapshot {
            selinux: Some(SelinuxSection {
                fcontext_rules: vec![
                    FcontextRule::Label {
                        spec: "/opt/app(/.*)?".into(),
                        file_type: FcontextFileType::All,
                        context: SelinuxContext {
                            user: "system_u".into(),
                            role: "object_r".into(),
                            type_: "httpd_sys_content_t".into(),
                            level: Some("s0".into()),
                        },
                        disposition: Disposition::included(),
                        aggregate: None,
                        values: None,
                    },
                    FcontextRule::Unlabel {
                        spec: "/opt/private".into(),
                        file_type: FcontextFileType::RegularFile,
                        disposition: Disposition::included(),
                        aggregate: None,
                        values: None,
                    },
                    FcontextRule::Equivalence {
                        subject: "/home1".into(),
                        labeled_like: "/home".into(),
                        disposition: Disposition::included(),
                        aggregate: None,
                        values: None,
                    },
                    FcontextRule::Unparsed {
                        raw: "garbage line".into(),
                        hosts: None,
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);
        let fcontext_items: Vec<&GenericRefItem> = result
            .iter()
            .filter(|i| i.tags == vec!["fcontext".to_string()])
            .collect();
        assert_eq!(fcontext_items.len(), 4);

        let keys: Vec<&str> = fcontext_items.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "/opt/app(/.*)?",
                "/opt/private",
                "/home1 = /home",
                "garbage line",
            ]
        );
        for key in &keys {
            assert!(
                !key.contains('{') && !key.contains("spec:") && !key.contains("disposition:"),
                "key leaked Debug struct syntax: {key}"
            );
        }
    }

    /// § 3.6's reference section: one pointer row per PAM or audit
    /// `config.files` entry, keyed by the whole path and carrying no
    /// content.
    ///
    /// The earlier form of this test asserted a basename key and a copy
    /// of the file content on a `SelinuxSection` carry-forward list. Both
    /// were the defect: the basename collided across directories (item
    /// 1.14) and the copy was a second place the same bytes lived, on a
    /// row no one could decide.
    #[test]
    fn test_selinux_pam_and_audit_point_at_configuration_files() {
        let snap = InspectionSnapshot {
            // A scanned host's section, its FIPS state read as off.
            selinux: Some(SelinuxSection {
                fips_mode: Some(false),
                ..Default::default()
            }),
            config: Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![
                    ConfigFileEntry {
                        path: "/etc/audit/rules.d/custom.rules".into(),
                        category: ConfigCategory::Audit,
                        content: "-w /etc/shadow -p wa".into(),
                        ..Default::default()
                    },
                    ConfigFileEntry {
                        path: "/etc/pam.d/custom-sshd".into(),
                        category: ConfigCategory::Pam,
                        content: "auth required pam_unix.so".into(),
                        ..Default::default()
                    },
                    ConfigFileEntry {
                        path: "/etc/myapp/app.conf".into(),
                        category: ConfigCategory::Other,
                        content: "port=8080".into(),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };

        let result = project_ref_selinux(&snap);

        let audit = result
            .iter()
            .find(|i| i.id == "/etc/audit/rules.d/custom.rules")
            .expect("the audit rule must have a pointer row");
        assert_eq!(audit.key, "/etc/audit/rules.d/custom.rules");
        assert_eq!(
            audit.summary,
            Some("decided under Configuration Files".into())
        );
        assert_eq!(audit.content, None);
        assert_eq!(audit.tags, vec!["audit-rule"]);

        let pam = result
            .iter()
            .find(|i| i.id == "/etc/pam.d/custom-sshd")
            .expect("the PAM config must have a pointer row");
        assert_eq!(pam.key, "/etc/pam.d/custom-sshd");
        assert_eq!(
            pam.summary,
            Some("decided under Configuration Files".into())
        );
        assert_eq!(pam.content, None);
        assert_eq!(pam.tags, vec!["pam"]);

        assert!(
            !result.iter().any(|i| i.id == "/etc/myapp/app.conf"),
            "an ordinary config file does not belong to this section"
        );
    }

    // ── project_reference orchestrator tests ───────────────────────

    #[test]
    fn test_project_reference_empty_snapshot() {
        let snap = InspectionSnapshot::default();

        let result = project_reference(&snap, &Default::default());

        assert!(result.scheduled_tasks.is_empty());
        assert!(result.non_rpm_software.is_empty());
        assert!(result.selinux.is_empty());
    }

    #[test]
    fn test_project_reference_populates_all_generic_sections() {
        let snap = InspectionSnapshot {
            scheduled_tasks: Some(ScheduledTaskSection {
                cron_jobs: vec![CronJob {
                    path: "/etc/cron.d/test".into(),
                    source: "file".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            non_rpm_software: Some(NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    name: "app".into(),
                    method: "binary".into(),
                    confidence: "high".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            selinux: Some(SelinuxSection {
                mode: inspectah_core::types::selinux::SelinuxModes::Host(
                    inspectah_core::types::selinux::HostSelinuxMode {
                        configured: Some(inspectah_core::types::selinux::SelinuxMode::Enforcing),
                        ..Default::default()
                    },
                ),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = project_reference(&snap, &Default::default());

        assert_eq!(result.scheduled_tasks.len(), 1);
        assert_eq!(result.non_rpm_software.len(), 1);
        // selinux: mode + fips = 2
        assert_eq!(result.selinux.len(), 2);
    }
}
