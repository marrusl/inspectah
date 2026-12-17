use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use inspectah_core::accounts::HostAccounts;
use inspectah_core::baseline::{BaselineData, TargetImageIdentity};
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::pipeline::{Collected, Pipeline};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::Executor;
use inspectah_core::traits::inspector::{
    InspectionContext, Inspector, InspectorError, InspectorOutput, RpmState,
};
use inspectah_core::traits::progress::ProgressSink;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::completeness::{Completeness, InspectorId, SectionData};
use inspectah_core::types::config::{
    ConfigFileEntry, ConfigShadow, shadow_matching_config_entries,
};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::nonrpm::{FileType, UnmanagedFile};
use inspectah_core::types::os::SystemType;
use inspectah_core::types::ownership::{
    AccountRef, HostUser, Ownership, OwnershipSection, PathRecord, TmpfilesLine, UserLookup,
};
use inspectah_core::types::progress::{InspectorOutcome, ProgressEvent};
use inspectah_core::types::storage::{
    ETC_TMPFILES_PREFIX, USR_LOCAL_TMPFILES_PREFIX, is_tmpfiles_fragment_in,
};
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::warnings::{Warning, WarningSeverity};

use crate::render::configtree::unmanaged_file_withheld;

/// The `inspector` a host account lookup failure's warning names.
const ACCOUNTS_WARNING_SOURCE: &str = "accounts";

/// Run all inspectors in parallel via `std::thread::scope`, routing each
/// inspector's typed SectionData to the corresponding snapshot field.
///
/// Inspectors are filtered by applicability before spawning. Each inspector
/// runs in its own scoped thread; results are joined and routed serially
/// by the main thread.
///
/// Panics inside any inspector are contained — the panicking inspector is
/// recorded as Failed without tearing down other threads.
///
/// Returns a `Pipeline<Collected>` containing the populated snapshot,
/// with its ownership section finished ([`finish_ownership`]). A caller
/// that records more paths after the inspectors, as the scan command's
/// unmanaged walk does, uses [`collect_shared`] instead.
pub fn collect(
    source: &SourceSystem,
    executor: &ScreenedExecutor<'_>,
    inspectors: &[Box<dyn Inspector>],
    target: &TargetImageIdentity,
    baseline: &BaselineData,
    progress: &dyn ProgressSink,
    cancelled: &AtomicBool,
) -> Pipeline<Collected> {
    let accounts = inspectah_collect::accounts::index_host_accounts(executor);
    let ownership = OwnershipRecorder::new();
    let mut pipeline = collect_shared(
        source, executor, inspectors, target, baseline, progress, cancelled, &accounts, &ownership,
    );
    finish_ownership(&mut pipeline.state.snapshot, executor, &accounts, ownership);
    pipeline
}

/// [`collect`] with the scan's account index and ownership recorder
/// supplied by the caller, who keeps both for the rest of the scan: every
/// later recording goes into the same recorder, and the caller runs
/// [`finish_ownership`] once, after the last one, with the same index.
/// The snapshot this returns has no ownership section yet.
#[allow(clippy::too_many_arguments)]
pub fn collect_shared(
    source: &SourceSystem,
    executor: &ScreenedExecutor<'_>,
    inspectors: &[Box<dyn Inspector>],
    target: &TargetImageIdentity,
    baseline: &BaselineData,
    progress: &dyn ProgressSink,
    cancelled: &AtomicBool,
    accounts: &HostAccounts<'_>,
    ownership: &OwnershipRecorder,
) -> Pipeline<Collected> {
    let mut snapshot = InspectionSnapshot::compared_with(target.clone(), baseline.clone());
    let mut failed: Vec<InspectorId> = Vec::new();
    let mut degraded: Vec<InspectorId> = Vec::new();

    // Applicability gate: filter inspectors by source system kind.
    // Inapplicable inspectors are recorded as Skipped without spawning.
    let source_kind = source.kind();
    let mut applicable: Vec<&Box<dyn Inspector>> = Vec::new();

    for inspector in inspectors {
        if inspector.applicable_to().contains(&source_kind) {
            applicable.push(inspector);
        } else {
            snapshot.warnings.push(Warning {
                inspector: format!("{:?}", inspector.id()),
                message: format!("skipped: not applicable to {source_kind:?}"),
                severity: Some(WarningSeverity::Info),
                ..Default::default()
            });
            progress.emit(ProgressEvent::InspectorFinished {
                id: inspector.id(),
                outcome: InspectorOutcome::Skipped {
                    reason: format!("not applicable to {source_kind:?}"),
                },
            });
        }
    }

    // ── Three-wave execution model ──────────────────────────────────
    //
    // Wave 1: RPM inspector + independent inspectors run in parallel
    //         with rpm_state: None.
    // Join:   Extract RpmState from RPM inspector output (if it ran).
    // Wave 2: Dependent inspectors run in parallel with enriched
    //         context containing rpm_state: Some(&rpm_state).
    //
    // For Slice 2a all non-RPM inspectors are independent (none need
    // rpm_state), so Wave 2 is empty. The partition and enrichment
    // path is exercised regardless — when Slice 2c adds dependent
    // inspectors, they will land in Wave 2 automatically.

    // Partition applicable inspectors into Wave 1 (independent) and
    // Wave 2 (rpm_state-dependent). RPM always runs in Wave 1.
    // Wave 2 inspectors receive enriched context with rpm_state.
    let mut wave1: Vec<&Box<dyn Inspector>> = Vec::new();
    let mut wave2: Vec<&Box<dyn Inspector>> = Vec::new();
    for insp in &applicable {
        if is_wave2(insp.id()) {
            wave2.push(insp);
        } else {
            wave1.push(insp);
        }
    }

    // Wave 1 base context — no rpm_state available yet.
    let base_ctx = InspectionContext {
        source_system: source,
        executor,
        rpm_state: None,
        baseline_data: baseline,
        accounts,
        ownership,
    };

    // Wave 1: parallel execution via std::thread::scope.
    let mut rpm_state = RpmState::default();
    let mut rpm_populated = false;

    std::thread::scope(|s| {
        let handles: Vec<_> = wave1
            .iter()
            .map(|inspector| {
                s.spawn(|| {
                    progress.emit(ProgressEvent::InspectorStarted(inspector.id()));
                    inspector.inspect(&base_ctx, progress)
                })
            })
            .collect();

        for (inspector, handle) in wave1.iter().zip(handles) {
            let was_rpm = handle_result(
                inspector.as_ref(),
                handle,
                &mut snapshot,
                &mut failed,
                &mut degraded,
                &mut rpm_state,
                progress,
            );
            if was_rpm {
                rpm_populated = true;
            }
        }
    });

    // Wave 2: dependent inspectors get enriched context with rpm_state.
    // rpm_state is Some when RPM succeeded (Ok or Degraded), None when
    // RPM failed entirely — Wave 2 inspectors use this to distinguish
    // "no data, can't classify" from "confirmed no RPM-owned paths."
    //
    // Cancellation check: if SIGINT arrived during wave 1, skip wave 2
    // entirely and emit Interrupted for all wave-2 inspectors.
    if !wave2.is_empty() && !cancelled.load(Ordering::SeqCst) {
        let wave2_rpm_state: Option<&RpmState> = if rpm_populated {
            Some(&rpm_state)
        } else {
            None
        };

        let enriched_ctx = InspectionContext {
            source_system: source,
            executor,
            rpm_state: wave2_rpm_state,
            baseline_data: baseline,
            accounts,
            ownership,
        };

        // Wave 2 does not mutate rpm_state — it only reads it.
        // A separate mutable tracker is used for completeness bookkeeping.
        //
        // Per-spawn cancellation: check `cancelled` before each spawn so
        // SIGINT between spawns prevents launching further inspectors.
        // Inspectors that were never started are simply omitted — the CLI
        // layer is responsible for emitting Interrupted for them.
        std::thread::scope(|s| {
            let handles: Vec<_> = wave2
                .iter()
                .filter_map(|inspector| {
                    if cancelled.load(Ordering::SeqCst) {
                        return None; // don't spawn
                    }
                    progress.emit(ProgressEvent::InspectorStarted(inspector.id()));
                    Some((
                        inspector,
                        s.spawn(|| inspector.inspect(&enriched_ctx, progress)),
                    ))
                })
                .collect();

            // Wave 2 inspectors don't produce RpmState, so pass a
            // throwaway — the real rpm_state is already finalized.
            let mut wave2_rpm = RpmState::default();
            for (inspector, handle) in handles {
                handle_result(
                    inspector.as_ref(),
                    handle,
                    &mut snapshot,
                    &mut failed,
                    &mut degraded,
                    &mut wave2_rpm,
                    progress,
                );
            }
        });
    } else if !wave2.is_empty() {
        // Cancelled before wave 2 started — no action needed here.
        // The CLI layer emits Interrupted for inspectors not in the snapshot.
    }

    // A failed NSS lookup leaves an owner unnamed; say why, so it is
    // not read as an orphan id. `finish_ownership` adds any lookup that
    // fails later.
    warn_account_failures(&mut snapshot, accounts);

    // Set completeness based on inspector outcomes
    snapshot.completeness = if failed.is_empty() && degraded.is_empty() {
        Completeness::Complete
    } else if failed.is_empty() {
        // Only degraded — partial data available for all sections
        Completeness::Partial {
            degraded_sections: degraded,
            reason: "one or more inspectors returned degraded results".into(),
        }
    } else {
        Completeness::Incomplete {
            failed_sections: failed,
            degraded_sections: degraded,
            reason: "one or more inspectors failed or returned degraded results".into(),
        }
    };

    // Populate source identity so exported snapshots identify the host
    snapshot.os_release = Some(source.os_release().clone());
    snapshot.system_type = source_system_type(source);

    // Populate meta with provenance information
    let hostname_source = match resolve_hostname(executor) {
        Some((hostname, source)) => {
            snapshot
                .meta
                .insert("hostname".into(), serde_json::Value::String(hostname));
            source
        }
        None => NO_HOSTNAME_SOURCE,
    };
    snapshot.meta.insert(
        "hostname_source".into(),
        serde_json::Value::String(hostname_source.into()),
    );
    snapshot.meta.insert(
        "timestamp".into(),
        serde_json::Value::String(inspectah_core::util::now_rfc3339_utc()),
    );
    snapshot.meta.insert(
        "inspectah_version".into(),
        serde_json::Value::String(env!("CARGO_PKG_VERSION").into()),
    );

    finalize_cross_inspector(&mut snapshot);

    Pipeline {
        state: Collected { snapshot },
    }
}

/// Add a warning for each failed account lookup `accounts` holds that the
/// snapshot does not already warn about.
fn warn_account_failures(snapshot: &mut InspectionSnapshot, accounts: &HostAccounts<'_>) {
    for failure in accounts.failures() {
        let message = failure.to_string();
        let warned = snapshot
            .warnings
            .iter()
            .any(|w| w.inspector == ACCOUNTS_WARNING_SOURCE && w.message == message);
        if !warned {
            snapshot.warnings.push(Warning {
                inspector: ACCOUNTS_WARNING_SOURCE.into(),
                message,
                severity: Some(WarningSeverity::Warning),
                ..Default::default()
            });
        }
    }
}

/// Finish the scan's ownership recordings and move them into the
/// snapshot: run once per scan, after every recording (the inspectors'
/// and the unmanaged walk's), with the index the inspectors used. The
/// recorder walks all ancestors in one pass, so the content rule wins
/// over the unmanaged rule whichever collection ran first. Then fills
/// the accounts the recorded paths and carried tmpfiles.d lines name
/// ([`fill_ownership_accounts`]), and warns about any account lookup
/// that failed since the inspectors ran, this pass's own included. The
/// ACL and capability detections (spec § 4.6) run here too, so each runs
/// once per scan on either entry point.
pub fn finish_ownership(
    snapshot: &mut InspectionSnapshot,
    executor: &dyn Executor,
    accounts: &HostAccounts<'_>,
    ownership: OwnershipRecorder,
) {
    let mut section = OwnershipSection {
        paths: ownership.finish(executor, accounts),
        acl: inspectah_collect::ownership_detect::detect_acls(executor),
        capabilities: inspectah_collect::ownership_detect::detect_capabilities(executor),
        ..Default::default()
    };
    let unread = fill_ownership_accounts(&mut section, snapshot, executor, accounts);
    snapshot.ownership = Some(section);
    snapshot.warnings.extend(unread);
    warn_account_failures(snapshot, accounts);
}

/// Fill `section.users` and `section.groups` (spec § 4.4's pass): every
/// named owner and group of a recorded file or directory and of a `/var`
/// directory, every account
/// a carried tmpfiles.d line names, and each found user's primary group.
/// Runs after the last recording and the ancestor walk, so it sees every
/// path the scan records. Returns a warning for each carried fragment it
/// could not read.
fn fill_ownership_accounts(
    section: &mut OwnershipSection,
    snapshot: &InspectionSnapshot,
    executor: &dyn Executor,
    accounts: &HostAccounts<'_>,
) -> Vec<Warning> {
    let mut named = NamedAccounts::default();
    // Step 1: the owners and groups of recorded paths, and of the `/var`
    // directories the storage collector read (spec § 4.5), which are
    // not recorded paths but name accounts the same way.
    for record in section.paths.values() {
        if let PathRecord::File { host, .. } | PathRecord::Directory { host, .. } = record {
            named.add_owner(host);
        }
    }
    let var_directories = snapshot
        .storage
        .as_ref()
        .map_or(&[][..], |s| s.var_directories.as_slice());
    for dir in var_directories {
        named.add_owner(&dir.ownership);
    }
    // Step 2: the accounts carried tmpfiles.d lines name, kept per
    // fragment too, so the renderer takes only the fragments it carries.
    let unread = carried_tmpfiles_fragments(snapshot, executor, |fragment, content| {
        let lines = TmpfilesLine::from_content(content);
        for line in &lines {
            named.users.extend(line.user.clone());
            named.groups.extend(line.group.clone());
        }
        if let Ok(dest) = Destination::new(fragment)
            && !lines.is_empty()
        {
            section
                .tmpfiles_accounts
                .entry(dest)
                .or_default()
                .extend(lines);
        }
    });

    // Step 2b: each system account of the host the base image lacks, so
    // the render can declare one nothing creates.
    if let Some(ug) = &snapshot.users_groups {
        let base = &snapshot.baseline;
        for user in &ug.system_users {
            if user.uid != 0 && !base.accounts.users.contains_key(&user.name) {
                named.users.insert(user.name.clone());
            }
        }
        for group in &ug.system_groups {
            if group.gid != 0 && !base.accounts.groups.contains_key(&group.name) {
                named.groups.insert(group.name.clone());
            }
        }
    }

    section.users = named
        .users
        .into_iter()
        .map(|name| {
            let lookup = accounts.user(&name);
            (name, lookup)
        })
        .collect();
    // Step 3: each found user's primary group, when it has a valid name.
    // An `Unnamed` one stays on the user, which marks it uncreatable.
    for lookup in section.users.values() {
        if let UserLookup::Found(HostUser {
            primary_group: AccountRef::Named { name, .. },
            ..
        }) = lookup
        {
            named.groups.insert(name.clone());
        }
    }
    section.groups = named
        .groups
        .into_iter()
        .map(|name| {
            let lookup = accounts.group(&name);
            (name, lookup)
        })
        .collect();
    unread
}

/// The account names the ownership section's `users` and `groups` hold,
/// gathered before any is looked up.
#[derive(Default)]
struct NamedAccounts {
    users: BTreeSet<AccountName>,
    groups: BTreeSet<AccountName>,
}

impl NamedAccounts {
    /// The owner and group of `host`, where the host named them. An
    /// `Unnamed` one has no account to create, and an unread path none
    /// to name.
    fn add_owner(&mut self, host: &Ownership) {
        let Ownership::Recorded { owner, group, .. } = host else {
            return;
        };
        if let AccountRef::Named { name, .. } = owner {
            self.users.insert(name.clone());
        }
        if let AccountRef::Named { name, .. } = group {
            self.groups.insert(name.clone());
        }
    }
}

/// Pass `visit` the image path and content of every carried tmpfiles.d
/// fragment, whatever its disposition: config entries under `/etc/tmpfiles.d/` from the
/// captured content, and unmanaged files under
/// `/usr/local/lib/tmpfiles.d/` read from the host, since the snapshot
/// holds no unmanaged content. An unmanaged fragment that is a symlink
/// is read at its target ([`carried_link_target`]) when the image holds
/// that target too; otherwise systemd finds nothing behind the link and
/// it names no account; the path passed is the link's own. Withheld
/// entries never ship and are not read. Returns a warning for each unmanaged fragment the host would not give.
fn carried_tmpfiles_fragments(
    snapshot: &InspectionSnapshot,
    executor: &dyn Executor,
    mut visit: impl FnMut(&str, &str),
) -> Vec<Warning> {
    let config = snapshot
        .config
        .as_ref()
        .map_or(&[][..], |c| c.files.as_slice());
    for entry in config
        .iter()
        .filter(|e| is_tmpfiles_fragment_in(&e.path, ETC_TMPFILES_PREFIX))
    {
        visit(&entry.path, &entry.content);
    }
    let mut unread = Vec::new();
    let items = snapshot
        .unmanaged_files
        .as_ref()
        .map_or(&[][..], |u| u.items.as_slice());
    let fragments = items.iter().filter(|i| {
        is_tmpfiles_fragment_in(&i.path, USR_LOCAL_TMPFILES_PREFIX)
            && unmanaged_file_withheld(i).is_none()
    });
    for item in fragments {
        let source = if item.file_type == FileType::Symlink {
            match carried_link_target(item, items, config) {
                Some(LinkTarget::Unmanaged(target)) => target,
                Some(LinkTarget::Config(entry)) => {
                    visit(&item.path, &entry.content);
                    continue;
                }
                None => continue,
            }
        } else {
            item
        };
        match executor.read_file(Path::new(&source.path)) {
            Ok(content) => visit(&item.path, &content),
            Err(err) => unread.push(Warning {
                inspector: ACCOUNTS_WARNING_SOURCE.into(),
                message: format!(
                    "could not read {} for the accounts its tmpfiles.d lines name: {err}",
                    source.path
                ),
                severity: Some(WarningSeverity::Warning),
                ..Default::default()
            }),
        }
    }
    unread
}

/// What a fragment link's target is in the image.
enum LinkTarget<'a> {
    /// A carried unmanaged file, whose content the host holds.
    Unmanaged(&'a UnmanagedFile),
    /// A carried config entry, whose content the snapshot holds.
    Config(&'a ConfigFileEntry),
}

/// The carried, not withheld target of `link`, resolved lexically against
/// the link's directory as the snapshot recorded it: a non-link unmanaged
/// item, or a config entry whose content was captured. Withheld config
/// entries are in their own list and never match. One hop only: a target
/// that is itself a link is not followed. `None` when the image does not
/// hold the target.
fn carried_link_target<'a>(
    link: &UnmanagedFile,
    items: &'a [UnmanagedFile],
    config: &'a [ConfigFileEntry],
) -> Option<LinkTarget<'a>> {
    let target = resolve_link_target(&link.path, &link.link_target)?;
    let unmanaged = items.iter().find(|i| {
        i.path == target && i.file_type != FileType::Symlink && unmanaged_file_withheld(i).is_none()
    });
    unmanaged.map(LinkTarget::Unmanaged).or_else(|| {
        config
            .iter()
            .find(|e| e.path == target && e.content_captured())
            .map(LinkTarget::Config)
    })
}

/// The absolute path a link at `link` with target `target` names,
/// normalized lexically: `.` and empty components dropped, `..` removes
/// the previous one and stays at `/`. A relative target is taken from
/// the link's directory. `None` for an empty target.
pub(crate) fn resolve_link_target(link: &str, target: &str) -> Option<String> {
    if target.is_empty() {
        return None;
    }
    let base = if target.starts_with('/') {
        ""
    } else {
        link.rsplit_once('/').map_or("", |(dir, _)| dir)
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(target.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// The static hostname, set by `hostnamectl set-hostname` or the installer.
const STATIC_HOSTNAME_PATH: &str = "/etc/hostname";

/// The kernel's current hostname: the transient name, which is what
/// `hostname` and `uname -n` print. On a DHCP-named host (a cloud
/// instance, a provisioned VM) this is the only name there is, and
/// `/etc/hostname` is empty.
const KERNEL_HOSTNAME_PATH: &str = "/proc/sys/kernel/hostname";

/// `meta["hostname_source"]` when no source names the host, so a scan that
/// found no name reads differently from a snapshot collected before the
/// source was recorded, which has no `hostname_source` at all.
const NO_HOSTNAME_SOURCE: &str = "none";

/// The kernel's hostname before anything sets one. It is not a valid
/// hostname, so no administrator can have chosen it.
const KERNEL_UNSET_HOSTNAME: &str = "(none)";

/// hostnamed's description of the host's names, as JSON: the `Describe()`
/// reply of `org.freedesktop.hostname1`, which `hostnamectl` relays.
const HOSTNAMECTL: &str = "hostnamectl";
const HOSTNAMECTL_ARGS: &[&str] = &["--json=short"];

/// hostnamed's `HostnameSource` for a kernel name that is systemd's
/// fallback (os-release's `DEFAULT_HOSTNAME` or the compiled-in default,
/// usually `localhost`) rather than a name anything set. The other
/// values are `static` and `transient`.
const HOSTNAME_SOURCE_DEFAULT: &str = "default";

/// The host's name and the file it was read from, recorded in the
/// snapshot as `meta["hostname"]` and `meta["hostname_source"]`.
///
/// The static name wins; an empty or whitespace-only `/etc/hostname`
/// falls back to the kernel's transient name. That name is dropped only
/// when it is the kernel's unset value, or when hostnamed reports it as
/// systemd's default: whether a kernel name was set is a matter of how
/// it got there, which its spelling cannot tell, so a `localhost` someone
/// set stays the host's name. When hostnamed cannot answer, the kernel
/// name is kept. `None` when neither file names the host, recorded as
/// [`NO_HOSTNAME_SOURCE`]. The source is written on every scan, so a
/// snapshot with no source predates this rule.
fn resolve_hostname(executor: &dyn Executor) -> Option<(String, &'static str)> {
    let read = |path: &str| {
        executor
            .read_file(std::path::Path::new(path))
            .ok()
            .map(|content| content.trim().to_string())
            .filter(|name| !name.is_empty())
    };
    if let Some(name) = read(STATIC_HOSTNAME_PATH) {
        return Some((name, STATIC_HOSTNAME_PATH));
    }
    read(KERNEL_HOSTNAME_PATH)
        .filter(|name| name != KERNEL_UNSET_HOSTNAME)
        .filter(|name| !is_systemd_default_hostname(executor, name))
        .map(|name| (name, KERNEL_HOSTNAME_PATH))
}

/// Whether hostnamed reports `kernel_name` as systemd's default hostname.
///
/// hostnamed (systemd 252 on RHEL 9, 257 on RHEL 10) calls the current
/// name `default` when it equals `/run/systemd/default-hostname`, which
/// PID 1 writes only when it fell back to the default at boot and which
/// hostnamed removes when a transient name is set. False when
/// `hostnamectl` is missing, fails, predates `--json`, prints something
/// unparseable, or describes a different name than the one read.
fn is_systemd_default_hostname(executor: &dyn Executor, kernel_name: &str) -> bool {
    let result = executor.run(HOSTNAMECTL, HOSTNAMECTL_ARGS);
    if !result.success() {
        return false;
    }
    let Ok(described) = serde_json::from_str::<serde_json::Value>(&result.stdout) else {
        return false;
    };
    described.get("Hostname").and_then(|v| v.as_str()) == Some(kernel_name)
        && described.get("HostnameSource").and_then(|v| v.as_str()) == Some(HOSTNAME_SOURCE_DEFAULT)
}

/// Reconcile facts that span two inspectors, once, after every inspector
/// has returned and before the snapshot leaves collection.
///
/// This boundary is the one every collection path crosses: the CLI scan
/// calls `collect()` directly and then `validate` and `redact`, never
/// `run_pipeline()`, and `run_pipeline()` calls this same `collect()`.
/// A pass placed in `orchestrate.rs` would be skipped by the production
/// scan.
///
/// Each pass is a separate function and every one of them is called
/// unconditionally. A pass's own missing-section checks are `return`s
/// inside that pass, never inside this dispatcher: a pass written into
/// the body of another pass would inherit that pass's early returns and
/// silently not run on hosts that take them, which no test or gate here
/// would catch.
pub fn finalize_cross_inspector(snapshot: &mut InspectionSnapshot) {
    shadow_unit_owned_paths(snapshot);
    shadow_repo_owned_paths(snapshot);
    crate::default_grub::settle_default_grub(snapshot);
}

/// A config file at the destination of an `rpm.repo_files` or
/// `rpm.gpg_keys` entry is decided by the repo toggle: the repo inventory
/// is what the stager writes. The pass, with the exclusion of what no repo
/// op can carry, is core's `settle_repo_ownership`, which the scan runs
/// again after redaction and an aggregate runs after its merge; its own
/// missing-section checks are its own returns.
fn shadow_repo_owned_paths(snapshot: &mut InspectionSnapshot) {
    inspectah_core::repo_ownership::settle_repo_ownership(snapshot);
}

/// A config file whose path appears in `units.drop_ins[].path` is
/// materialized by the units section, under that entry's own decision.
/// That list holds every path the units section owns under
/// `/etc/systemd/system`: drop-ins of every kind, including those under a
/// name that does not parse, and full shadows (§ 7.7 of the units spec).
/// A mask has no file, and a storage unit's file is a config entry, so
/// neither is in it. The config tree subtracts each listed path
/// unconditionally (`render::configtree::service_owned_paths`). Two live toggles over
/// one carriage decision let an included config entry ship nothing and
/// an excluded one ship anyway; marking the config entry inventory
/// leaves exactly one decision and makes that subtraction correct by
/// construction rather than by accident.
///
/// The criterion is the drop-in list, not the services inspector's
/// degraded flag: the services inspector returns `Err` when its
/// collection fails, so a path can appear here only when the entry that
/// owns it was really collected.
fn shadow_unit_owned_paths(snapshot: &mut InspectionSnapshot) {
    let Some(services) = snapshot.units.as_ref() else {
        return;
    };
    let owned: std::collections::BTreeSet<Destination> = services
        .drop_ins
        .iter()
        .filter_map(|d| Destination::new(&d.path).ok())
        .collect();
    if owned.is_empty() {
        return;
    }
    shadow_matching_config_entries(snapshot.config.as_mut(), &owned, ConfigShadow::Units);
}

/// Process a single inspector's join result: route section data, record
/// warnings/failures, collect redaction hints, and extract RpmState when
/// the RPM inspector succeeds.
///
/// Returns `true` when the RPM inspector's output was successfully
/// extracted into `rpm_state` (both Ok and Degraded paths).
fn handle_result(
    inspector: &dyn Inspector,
    handle: std::thread::ScopedJoinHandle<'_, Result<InspectorOutput, InspectorError>>,
    snapshot: &mut InspectionSnapshot,
    failed: &mut Vec<InspectorId>,
    degraded: &mut Vec<InspectorId>,
    rpm_state: &mut RpmState,
    progress: &dyn ProgressSink,
) -> bool {
    let mut rpm_extracted = false;

    match handle.join() {
        Ok(Ok(output)) => {
            // Extract RpmState from RPM inspector output before routing
            if inspector.id() == InspectorId::Rpm
                && let SectionData::Rpm(ref rpm) = output.section
            {
                extract_rpm_state(rpm, rpm_state);
                rpm_extracted = true;
            }
            route_section(snapshot, output.section);
            snapshot.warnings.extend(output.warnings);
            snapshot.redaction_hints.extend(output.redaction_hints);
            progress.emit(ProgressEvent::InspectorFinished {
                id: inspector.id(),
                outcome: InspectorOutcome::Complete,
            });
        }
        Ok(Err(InspectorError::Skipped { reason })) => {
            snapshot.warnings.push(Warning {
                inspector: format!("{:?}", inspector.id()),
                message: format!("skipped: {reason}"),
                severity: Some(WarningSeverity::Info),
                ..Default::default()
            });
            progress.emit(ProgressEvent::InspectorFinished {
                id: inspector.id(),
                outcome: InspectorOutcome::Skipped {
                    reason: reason.clone(),
                },
            });
        }
        Ok(Err(InspectorError::Degraded {
            partial, reason, ..
        })) => {
            // Extract RpmState from degraded RPM output too — partial
            // data is still valid for Wave 2 classification.
            if inspector.id() == InspectorId::Rpm
                && let SectionData::Rpm(ref rpm) = partial.section
            {
                extract_rpm_state(rpm, rpm_state);
                rpm_extracted = true;
            }
            route_section(snapshot, partial.section);
            snapshot.warnings.extend(partial.warnings);
            snapshot.redaction_hints.extend(partial.redaction_hints);
            snapshot.warnings.push(Warning {
                inspector: format!("{:?}", inspector.id()),
                message: format!("degraded: {reason}"),
                severity: Some(WarningSeverity::Warning),
                ..Default::default()
            });
            degraded.push(inspector.id());
            progress.emit(ProgressEvent::InspectorFinished {
                id: inspector.id(),
                outcome: InspectorOutcome::Degraded {
                    reason: reason.clone(),
                },
            });
        }
        Ok(Err(InspectorError::Failed { reason })) => {
            snapshot.warnings.push(Warning {
                inspector: format!("{:?}", inspector.id()),
                message: format!("failed: {reason}"),
                severity: Some(WarningSeverity::Error),
                ..Default::default()
            });
            failed.push(inspector.id());
            progress.emit(ProgressEvent::InspectorFinished {
                id: inspector.id(),
                outcome: InspectorOutcome::Failed {
                    reason: reason.clone(),
                },
            });
        }
        Err(_panic) => {
            // Panic contained — record as Failed
            failed.push(inspector.id());
            snapshot.warnings.push(Warning {
                inspector: format!("{:?}", inspector.id()),
                message: "inspector panicked".into(),
                severity: Some(WarningSeverity::Error),
                ..Default::default()
            });
            progress.emit(ProgressEvent::InspectorFinished {
                id: inspector.id(),
                outcome: InspectorOutcome::Failed {
                    reason: "inspector panicked".into(),
                },
            });
        }
    }

    rpm_extracted
}

/// Populate RpmState from an RpmSection's data.
///
/// Extracts installed package names, full package list, verification
/// results, module streams, and file ownership. Builds `owned_paths`
/// (filtered to `/etc`) and `path_to_package` reverse index from the
/// file ownership data produced by the RPM inspector.
fn extract_rpm_state(rpm: &inspectah_core::types::rpm::RpmSection, state: &mut RpmState) {
    state.installed_packages = rpm.packages_added.iter().map(|p| p.name.clone()).collect();
    state.packages = rpm.packages_added.clone();
    state.verification_results = rpm.rpm_va_complete.then(|| rpm.rpm_va.clone());
    state.module_streams = rpm.module_streams.clone();

    // Build owned_paths and path_to_package from file ownership data.
    // owned_paths: only /etc paths (config tree scope).
    // path_to_package: maps each /etc path to its owning package's index
    // in state.packages.
    //
    // Also build a full path→package_name map (all paths, not just /etc)
    // for RpmVaEntry.package attribution below.
    let pkg_index: std::collections::HashMap<&str, usize> = state
        .packages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.name.as_str(), i))
        .collect();

    let mut path_to_name: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();

    for entry in &rpm.file_ownership {
        let pkg_idx = pkg_index.get(entry.package_name.as_str()).copied();
        for path_str in &entry.paths {
            path_to_name.insert(path_str.as_str(), entry.package_name.as_str());
            if path_str.starts_with("/etc") {
                let path = std::path::PathBuf::from(path_str);
                state.owned_paths.insert(path.clone());
                if let Some(idx) = pkg_idx {
                    state.path_to_package.insert(path, idx);
                }
            }
        }
    }

    // Annotate RpmVaEntry.package from file ownership data.
    // rpm -Va output has paths but not package names; cross-reference
    // against the ownership index to fill in the owning package.
    for va in state.verification_results.iter_mut().flatten() {
        if va.package.is_none()
            && let Some(&pkg_name) = path_to_name.get(va.path.as_str())
        {
            va.package = Some(pkg_name.to_string());
        }
    }
}

/// Classify whether an inspector belongs to Wave 2 (depends on RPM state).
fn is_wave2(id: InspectorId) -> bool {
    !matches!(id, InspectorId::Rpm | InspectorId::Subscription)
}

/// Map a SourceSystem variant to the corresponding SystemType for the snapshot.
fn source_system_type(source: &SourceSystem) -> SystemType {
    match source {
        SourceSystem::PackageBased { .. } => SystemType::PackageMode,
        SourceSystem::RpmOstree { .. } => SystemType::RpmOstree,
        SourceSystem::Bootc { .. } => SystemType::Bootc,
    }
}

/// Route a typed SectionData variant to the correct snapshot field.
fn route_section(snapshot: &mut InspectionSnapshot, section: SectionData) {
    match section {
        SectionData::Rpm(s) => snapshot.rpm = Some(s),
        SectionData::Config(s) => snapshot.config = Some(s),
        SectionData::Units(s) => snapshot.units = Some(s),
        SectionData::Network(s) => snapshot.network = Some(s),
        SectionData::Storage(s) => snapshot.storage = Some(s),
        SectionData::ScheduledTasks(s) => snapshot.scheduled_tasks = Some(s),
        SectionData::Containers(s) => snapshot.containers = Some(s),
        SectionData::NonRpmSoftware(s) => snapshot.non_rpm_software = Some(s),
        SectionData::KernelBoot(s) => snapshot.kernel_boot = Some(s),
        SectionData::Selinux(s) => snapshot.selinux = Some(s),
        SectionData::UsersGroups(s) => snapshot.users_groups = Some(s),
        SectionData::Subscription(s) => snapshot.subscription = Some(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_collect::executor::mock::MockExecutor;
    use inspectah_collect::inspectors::config::ConfigInspector;
    use inspectah_collect::inspectors::rpm::RpmInspector;
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::traits::inspector::InspectorOutput;
    use inspectah_core::traits::progress::{NullProgress, ProgressSink, VecProgress};
    use inspectah_core::types::completeness::SourceSystemKind;
    use inspectah_core::types::config::ConfigFileKind;
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::progress::{InspectorOutcome, ProgressEvent};
    use inspectah_core::types::redaction::{Confidence, RedactionHint};
    use inspectah_core::types::system::SourceSystem;
    use std::sync::atomic::AtomicBool;

    /// The query the unmanaged walk reads RPM ownership with. Without an
    /// answer, or with an empty one, it skips the walk, as on a host whose
    /// rpmdb is unreadable.
    const OWNED_SET_QUERY: &str = "rpm --query --all --qf [%{FILESTATES} %{FILENAMES}\\n]";

    /// Mock inspector that always returns Failed.
    struct FailingInspector;
    impl Inspector for FailingInspector {
        fn id(&self) -> InspectorId {
            InspectorId::Config
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            _ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            Err(InspectorError::Failed {
                reason: "test failure".into(),
            })
        }
    }

    /// Mock inspector that returns Degraded with partial data.
    struct DegradedInspector;
    impl Inspector for DegradedInspector {
        fn id(&self) -> InspectorId {
            InspectorId::Network
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            _ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            Err(InspectorError::Degraded {
                partial: Box::new(InspectorOutput {
                    section: SectionData::Network(Default::default()),
                    warnings: vec![],
                    redaction_hints: vec![],
                }),
                reason: "partial data only".into(),
            })
        }
    }

    /// Mock inspector that always returns Skipped.
    struct SkippedInspector;
    impl Inspector for SkippedInspector {
        fn id(&self) -> InspectorId {
            InspectorId::Storage
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            _ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            Err(InspectorError::Skipped {
                reason: "not applicable".into(),
            })
        }
    }

    fn test_os_release() -> OsRelease {
        OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        }
    }

    fn build_test_mock() -> MockExecutor {
        let rpm_qa_output = "\
0:bash-5.2.26-3.el9.x86_64
0:httpd-2.4.57-5.el9.x86_64
";
        MockExecutor::new()
            .with_command(
                "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
                ExecResult {
                    stdout: rpm_qa_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // The file-flags query: no %ghost path.
            .with_command(
                "rpm -qa --queryformat [%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\\n]",
                ExecResult::default(),
            )
    }

    #[test]
    fn test_collect_produces_pipeline_collected() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        // Pipeline produced a Collected state with rpm data
        assert!(pipeline.state.snapshot.rpm.is_some());
        let rpm = pipeline.state.snapshot.rpm.unwrap();
        assert_eq!(rpm.packages_added.len(), 2);
    }

    /// Every inspector the scan runs, as `run_scan` lists them.
    fn every_scan_inspector() -> Vec<Box<dyn Inspector>> {
        use inspectah_collect::inspectors::{
            containers::ContainersInspector, kernelboot::KernelbootInspector,
            network::NetworkInspector, nonrpm::NonRpmInspector, scheduled::ScheduledTasksInspector,
            selinux::SelinuxInspector, storage::StorageInspector,
            subscription::SubscriptionInspector, units::UnitsInspector,
            users::UsersGroupsInspector,
        };
        vec![
            Box::new(RpmInspector::new()),
            Box::new(UnitsInspector::new()),
            Box::new(StorageInspector::new()),
            Box::new(KernelbootInspector::new()),
            Box::new(NetworkInspector::new()),
            Box::new(ContainersInspector::new()),
            Box::new(UsersGroupsInspector::new()),
            Box::new(ScheduledTasksInspector::new()),
            Box::new(ConfigInspector::new()),
            Box::new(SelinuxInspector::new()),
            Box::new(NonRpmInspector::new()),
            Box::new(SubscriptionInspector::new()),
        ]
    }

    /// A host whose rpm database is missing: rpm, as it does on a real
    /// host, answers every query from the empty one it would create.
    #[test]
    fn a_missing_rpm_database_runs_no_rpm_or_dnf_command_in_a_scan() {
        use inspectah_collect::executor::rpmdb_guard::{RPM_DATABASE_MISSING_CODE, RpmDbGuard};
        const LOCATION_QUERY: &str = "rpm --eval %{_dbpath}";
        let exec = MockExecutor::new()
            .with_command(
                LOCATION_QUERY,
                ExecResult {
                    stdout: "/var/lib/rpm\n".into(),
                    ..Default::default()
                },
            )
            .with_command_prefix("rpm ", ExecResult::default())
            .with_command_prefix("dnf ", ExecResult::default())
            .with_command_prefix("env ", ExecResult::default());
        let guard = RpmDbGuard::new(&exec);
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let pipeline = collect(
            &source,
            &ScreenedExecutor::new(&guard),
            &every_scan_inspector(),
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        let database_commands: Vec<String> = exec
            .command_log()
            .into_iter()
            .filter(|c| {
                c != LOCATION_QUERY
                    && (c.starts_with("rpm ") || c.starts_with("dnf ") || c.contains(" dnf "))
            })
            .collect();
        assert_eq!(database_commands, Vec::<String>::new());
        let warning = guard
            .warning()
            .expect("the missing database is warned about");
        assert_eq!(warning.code(), Some(RPM_DATABASE_MISSING_CODE));
        assert!(
            warning
                .message
                .contains("no rpm database was found in /var/lib/rpm")
        );
        // The rest of the snapshot takes the unknown paths: no package
        // section, and the scan reported as incomplete rather than clean.
        let snapshot = pipeline.state.snapshot;
        assert!(snapshot.rpm.is_none());
        assert!(matches!(
            snapshot.completeness,
            Completeness::Incomplete { .. }
        ));
    }

    /// The same host with its database in place runs rpm as before.
    #[test]
    fn a_present_rpm_database_runs_rpm_in_a_scan() {
        use inspectah_collect::executor::rpmdb_guard::RpmDbGuard;
        let exec = build_test_mock()
            .with_command(
                "rpm --eval %{_dbpath}",
                ExecResult {
                    stdout: "/var/lib/rpm\n".into(),
                    ..Default::default()
                },
            )
            .with_file("/var/lib/rpm/rpmdb.sqlite", "");
        let guard = RpmDbGuard::new(&exec);
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
        let pipeline = collect(
            &source,
            &ScreenedExecutor::new(&guard),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );
        assert_eq!(guard.warning(), None);
        let rpm = pipeline.state.snapshot.rpm.expect("rpm section");
        assert_eq!(rpm.packages_added.len(), 2);
    }

    #[test]
    fn test_collect_handles_inspector_failure() {
        // Empty rpm output triggers a Failed error from RpmInspector
        let exec = MockExecutor::new().with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ExecResult {
                stdout: "".into(),
                exit_code: 0,
                ..Default::default()
            },
        );
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        // rpm section should be None (failed)
        assert!(pipeline.state.snapshot.rpm.is_none());

        // Should have an error warning about the failure
        assert!(
            pipeline
                .state
                .snapshot
                .warnings
                .iter()
                .any(|w| w.message.contains("failed"))
        );
    }

    #[test]
    fn test_collect_routes_section_data_correctly() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        // RPM routed correctly
        assert!(pipeline.state.snapshot.rpm.is_some());
        // Other sections remain None (no inspectors for them)
        assert!(pipeline.state.snapshot.config.is_none());
        assert!(pipeline.state.snapshot.units.is_none());
        assert!(pipeline.state.snapshot.network.is_none());
        assert!(pipeline.state.snapshot.storage.is_none());
    }

    #[test]
    fn test_collect_sets_source_identity() {
        let exec = build_test_mock().with_file("/etc/hostname", "testhost.example.com\n");
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );
        let snap = &pipeline.state.snapshot;

        // os_release must be populated from the source system
        assert!(snap.os_release.is_some(), "os_release must be set");
        let os = snap.os_release.as_ref().unwrap();
        assert_eq!(os.id, "rhel");
        assert_eq!(os.version_id, "9.4");

        // system_type must reflect the source
        assert_eq!(
            snap.system_type,
            inspectah_core::types::os::SystemType::PackageMode
        );

        // meta must contain hostname and inspectah_version
        assert!(
            snap.meta.contains_key("hostname"),
            "meta must contain hostname"
        );
        assert_eq!(
            snap.meta["hostname"].as_str().unwrap(),
            "testhost.example.com"
        );
        assert!(
            snap.meta.contains_key("inspectah_version"),
            "meta must contain inspectah_version"
        );
        assert!(
            snap.meta.contains_key("timestamp"),
            "meta must contain timestamp"
        );
    }

    #[test]
    fn test_collect_source_identity_without_hostname() {
        // No /etc/hostname file — hostname should be absent from meta
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );
        let snap = &pipeline.state.snapshot;

        // os_release and system_type still set
        assert!(snap.os_release.is_some());
        assert_eq!(
            snap.system_type,
            inspectah_core::types::os::SystemType::PackageMode
        );

        // hostname absent when no file names the host, and the source says
        // so, which a snapshot from before the source was recorded cannot
        assert!(
            !snap.meta.contains_key("hostname"),
            "hostname should be absent when /etc/hostname is missing"
        );
        assert_eq!(
            snap.meta.get("hostname_source"),
            Some(&serde_json::json!("none")),
        );
        // version and timestamp still present
        assert!(snap.meta.contains_key("inspectah_version"));
        assert!(snap.meta.contains_key("timestamp"));
    }

    /// The hostname falls back from the static name to the kernel's
    /// (transient) name, and `meta["hostname_source"]` names the file that
    /// supplied it. A host whose `/etc/hostname` is empty and whose name
    /// comes from DHCP is the measured real-host case (`rhel9`). A kernel
    /// name is dropped only when hostnamed says it is systemd's default,
    /// never for its spelling: a `localhost` someone set is a name.
    #[test]
    fn test_collect_hostname_source_order() {
        const STATIC: &str = "/etc/hostname";
        const KERNEL: &str = "/proc/sys/kernel/hostname";
        /// hostnamed's answer for a kernel name and a source.
        fn describe(hostname: &str, source: &str) -> Option<(i32, String)> {
            Some((
                0,
                serde_json::json!({"Hostname": hostname, "StaticHostname": null, "HostnameSource": source})
                    .to_string(),
            ))
        }
        /// (case, /etc/hostname, /proc/sys/kernel/hostname,
        ///  `hostnamectl --json=short` exit code and stdout, expected (hostname, source))
        type Case<'a> = (
            &'a str,
            Option<&'a str>,
            Option<&'a str>,
            Option<(i32, String)>,
            Option<(&'a str, &'a str)>,
        );
        let cases: Vec<Case> = vec![
            (
                "static present wins over kernel",
                Some("web-01\n"),
                Some("dhcp-10-0-0-5\n"),
                describe("web-01", "static"),
                Some(("web-01", STATIC)),
            ),
            (
                "static present, no kernel file",
                Some("web-01\n"),
                None,
                None,
                Some(("web-01", STATIC)),
            ),
            (
                "static localhost is a name",
                Some("localhost\n"),
                Some("localhost\n"),
                describe("localhost", "default"),
                Some(("localhost", STATIC)),
            ),
            (
                "empty static falls back to kernel",
                Some(""),
                Some("rhel9\n"),
                describe("rhel9", "transient"),
                Some(("rhel9", KERNEL)),
            ),
            (
                "whitespace-only static falls back to kernel",
                Some("  \n\t\n"),
                Some("rhel9\n"),
                describe("rhel9", "transient"),
                Some(("rhel9", KERNEL)),
            ),
            (
                "missing static falls back to kernel",
                None,
                Some("ip-10-0-0-5.ec2.internal\n"),
                describe("ip-10-0-0-5.ec2.internal", "transient"),
                Some(("ip-10-0-0-5.ec2.internal", KERNEL)),
            ),
            ("both absent", None, None, None, None),
            (
                "empty static, empty kernel",
                Some(""),
                Some("\n"),
                None,
                None,
            ),
            (
                "kernel default name is not a hostname",
                Some(""),
                Some("(none)\n"),
                None,
                None,
            ),
            (
                "systemd default name is not a hostname",
                Some(""),
                Some("localhost\n"),
                describe("localhost", "default"),
                None,
            ),
            (
                "a distribution default name is not a hostname",
                None,
                Some("fedora\n"),
                describe("fedora", "default"),
                None,
            ),
            (
                "a transient localhost someone set is a name",
                Some(""),
                Some("localhost\n"),
                describe("localhost", "transient"),
                Some(("localhost", KERNEL)),
            ),
            (
                "a transient localhost.localdomain someone set is a name",
                None,
                Some("localhost.localdomain\n"),
                describe("localhost.localdomain", "transient"),
                Some(("localhost.localdomain", KERNEL)),
            ),
            (
                "hostnamectl missing keeps the kernel name",
                Some(""),
                Some("localhost\n"),
                None,
                Some(("localhost", KERNEL)),
            ),
            (
                "hostnamectl without --json keeps the kernel name",
                Some(""),
                Some("localhost\n"),
                Some((1, String::new())),
                Some(("localhost", KERNEL)),
            ),
            (
                "unparseable hostnamectl output keeps the kernel name",
                Some(""),
                Some("localhost\n"),
                Some((0, "not json".into())),
                Some(("localhost", KERNEL)),
            ),
            (
                "a default verdict about another name keeps the kernel name",
                Some(""),
                Some("rhel9\n"),
                describe("localhost", "default"),
                Some(("rhel9", KERNEL)),
            ),
        ];

        for (case, static_name, kernel_name, hostnamectl, expected) in cases {
            let mut exec = MockExecutor::new();
            if let Some(content) = static_name {
                exec = exec.with_file(STATIC, content);
            }
            if let Some(content) = kernel_name {
                exec = exec.with_file(KERNEL, content);
            }
            if let Some((exit_code, stdout)) = hostnamectl {
                exec = exec.with_command(
                    "hostnamectl --json=short",
                    ExecResult {
                        stdout,
                        stderr: String::new(),
                        exit_code,
                    },
                );
            }
            let source = SourceSystem::PackageBased {
                os_release: test_os_release(),
            };
            let pipeline = collect(
                &source,
                &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
                &[],
                &inspectah_core::test_support::test_target(),
                &inspectah_core::test_support::test_base(),
                &NullProgress,
                &AtomicBool::new(false),
            );
            let meta = &pipeline.state.snapshot.meta;
            let actual = meta
                .get("hostname")
                .and_then(|v| v.as_str())
                .map(|h| (h, meta.get("hostname_source").and_then(|v| v.as_str())));
            let expected = expected.map(|(h, s)| (h, Some(s)));
            assert_eq!(actual, expected, "case: {case}");
            if expected.is_none() {
                assert_eq!(
                    meta.get("hostname_source"),
                    Some(&serde_json::json!("none")),
                    "case: {case}: an unnamed host records that no source named it"
                );
            }
        }
    }

    // --- Completeness tracking tests ---

    #[test]
    fn test_completeness_complete_when_all_succeed() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        assert_eq!(
            pipeline.state.snapshot.completeness,
            Completeness::Complete,
            "all inspectors succeeded -> completeness must be Complete"
        );
    }

    #[test]
    fn test_completeness_incomplete_when_inspector_fails() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(FailingInspector)];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        match &pipeline.state.snapshot.completeness {
            Completeness::Incomplete {
                failed_sections,
                reason,
                ..
            } => {
                assert!(
                    failed_sections.contains(&InspectorId::Config),
                    "Config inspector failed, must appear in failed_sections"
                );
                assert!(!reason.is_empty(), "reason must explain the incompleteness");
            }
            other => panic!("expected Incomplete, got {other:?}"),
        }
    }

    #[test]
    fn test_completeness_partial_when_inspector_degraded() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(DegradedInspector)];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        // Partial data should be routed
        assert!(
            pipeline.state.snapshot.network.is_some(),
            "degraded inspector's partial data must be routed"
        );

        // Completeness must reflect the degradation
        match &pipeline.state.snapshot.completeness {
            Completeness::Partial {
                degraded_sections, ..
            } => {
                assert!(
                    degraded_sections.contains(&InspectorId::Network),
                    "Network inspector degraded, must appear in degraded_sections"
                );
            }
            other => panic!("expected Partial, got {other:?}"),
        }
    }

    #[test]
    fn test_completeness_complete_when_inspector_skipped() {
        // Skipped is intentional (inapplicable) — should NOT affect completeness
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(SkippedInspector)];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        assert_eq!(
            pipeline.state.snapshot.completeness,
            Completeness::Complete,
            "skipped inspectors are intentional, completeness must still be Complete"
        );
    }

    #[test]
    fn test_completeness_incomplete_with_mixed_failures() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(RpmInspector::new()),
            Box::new(FailingInspector),
            Box::new(DegradedInspector),
            Box::new(SkippedInspector),
        ];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        match &pipeline.state.snapshot.completeness {
            Completeness::Incomplete {
                failed_sections,
                degraded_sections,
                ..
            } => {
                assert_eq!(failed_sections.len(), 1, "one inspector failed");
                assert!(failed_sections.contains(&InspectorId::Config));
                assert_eq!(
                    degraded_sections.len(),
                    1,
                    "one inspector degraded (skipped is not degraded)"
                );
                assert!(degraded_sections.contains(&InspectorId::Network));
            }
            other => panic!("expected Incomplete, got {other:?}"),
        }
    }

    // --- Account index tests ---

    /// Records the owner names one wave's context gives uids 1000 and 3000.
    struct AccountProbe {
        id: InspectorId,
        seen: std::sync::Arc<std::sync::Mutex<Vec<inspectah_core::types::ownership::AccountRef>>>,
    }
    impl Inspector for AccountProbe {
        fn id(&self) -> InspectorId {
            self.id
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            let mut seen = self.seen.lock().expect("probe lock");
            seen.push(ctx.accounts.user_ref(1000));
            seen.push(ctx.accounts.user_ref(3000));
            Err(InspectorError::Skipped {
                reason: "probe".into(),
            })
        }
    }

    #[test]
    fn test_collect_shares_one_account_index_across_waves() {
        use inspectah_core::types::account_name::AccountName;
        use inspectah_core::types::ownership::AccountRef;
        let ok = |stdout: &str| ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        };
        let exec = MockExecutor::new()
            .with_command(
                "getent passwd",
                ok("alice:x:1000:1000::/home/alice:/bin/bash\n"),
            )
            .with_command(
                "getent passwd 3000",
                ok("svc:*:3000:3000::/:/sbin/nologin\n"),
            );
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let probe = |id| AccountProbe {
            id,
            seen: std::sync::Arc::clone(&seen),
        };
        // Subscription runs in wave 1, Units in wave 2.
        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(probe(InspectorId::Subscription)),
            Box::new(probe(InspectorId::Units)),
        ];
        collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        let named = |name: &str, id| AccountRef::Named {
            name: AccountName::parse(name).expect("valid name"),
            id,
        };
        assert_eq!(
            *seen.lock().expect("probe lock"),
            vec![
                named("alice", 1000),
                named("svc", 3000),
                named("alice", 1000),
                named("svc", 3000),
            ],
        );
        // NSS was asked for the enumeration and the by-id lookup once
        // each, across both waves.
        let log = exec.command_log();
        let count = |cmd: &str| log.iter().filter(|c| *c == cmd).count();
        assert_eq!(count("getent passwd"), 1, "enumerated once per scan");
        assert_eq!(
            count("getent passwd 3000"),
            1,
            "by-id answer cached across waves"
        );
        assert_eq!(
            count("getent passwd 1000"),
            0,
            "enumerated id needs no lookup"
        );
    }

    #[test]
    fn test_collect_warns_on_failed_account_lookups_only() {
        let exec = MockExecutor::new()
            .with_command(
                "getent passwd",
                ExecResult {
                    stderr: "nss backend offline".into(),
                    exit_code: 1,
                    ..Default::default()
                },
            )
            .with_command(
                "getent group",
                ExecResult {
                    exit_code: 2,
                    ..Default::default()
                },
            );
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &[],
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );
        let warnings: Vec<_> = pipeline
            .state
            .snapshot
            .warnings
            .iter()
            .filter(|w| w.inspector == ACCOUNTS_WARNING_SOURCE)
            .collect();
        assert_eq!(
            warnings.len(),
            1,
            "the group miss is no failure: {warnings:?}"
        );
        assert!(
            warnings[0]
                .message
                .contains("`getent passwd` failed: exit status 1: nss backend offline"),
            "{}",
            warnings[0].message
        );
        assert_eq!(warnings[0].severity, Some(WarningSeverity::Warning));
    }

    /// Records one content path through the context's recorder.
    struct OwnershipProbe {
        id: InspectorId,
        path: &'static str,
    }
    impl Inspector for OwnershipProbe {
        fn id(&self) -> InspectorId {
            self.id
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            ctx.ownership
                .record_content(ctx.executor, self.path, self.path);
            Err(InspectorError::Skipped {
                reason: "probe".into(),
            })
        }
    }

    fn ownership_paths(snapshot: &InspectionSnapshot) -> Vec<&str> {
        snapshot
            .ownership
            .as_ref()
            .expect("the scan records an ownership section")
            .paths
            .keys()
            .map(Destination::as_str)
            .collect()
    }

    #[test]
    fn test_collect_moves_both_waves_ownership_into_the_snapshot() {
        let exec = MockExecutor::new()
            .with_dir("/etc/app", vec!["a.conf"])
            .with_file_mode("/etc/app", 0o040_750)
            .with_file("/etc/app/a.conf", "a\n")
            .with_dir("/etc/b", vec!["b.conf"])
            .with_file("/etc/b/b.conf", "b\n");
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        // Subscription runs in wave 1, Units in wave 2.
        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(OwnershipProbe {
                id: InspectorId::Subscription,
                path: "/etc/app/a.conf",
            }),
            Box::new(OwnershipProbe {
                id: InspectorId::Units,
                path: "/etc/b/b.conf",
            }),
        ];
        let snapshot = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        )
        .state
        .snapshot;

        // The `0750` ancestor is recorded; the `0755 root:root` one is not.
        assert_eq!(
            ownership_paths(&snapshot),
            vec!["/etc/app", "/etc/app/a.conf", "/etc/b/b.conf"]
        );
    }

    /// The scan's lifecycle: the inspectors and a later unmanaged walk
    /// record into one recorder, named from one account index, finished
    /// once. The content rule's visit of a `0755 root:root` directory
    /// through a link outranks the walk's later recording of that link.
    #[test]
    fn test_one_recorder_and_index_span_the_inspectors_and_the_unmanaged_walk() {
        let exec = MockExecutor::new()
            .with_command(
                "getent passwd",
                ExecResult {
                    stdout: "appsvc:x:1001:1001::/opt/app:/sbin/nologin\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_dir("/opt", vec!["keys", "app"])
            .with_link("/opt/keys", "/srv/keys")
            .with_dir("/srv/keys", vec!["k.gpg"])
            .with_file("/srv/keys/k.gpg", "key\n")
            .with_dir("/opt/app", vec!["run"])
            .with_file("/opt/app/run", "#!/bin/sh\n")
            .with_owner("/opt/app/run", 1001, 1001)
            .with_command("test -L /opt/keys", ExecResult::default())
            .with_command(
                OWNED_SET_QUERY,
                ExecResult {
                    stdout: "0 /usr/bin/bash\n".into(),
                    ..Default::default()
                },
            );
        let screened = inspectah_core::machine_state::ScreenedExecutor::new(&exec);
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(OwnershipProbe {
            id: InspectorId::Rpm,
            path: "/opt/keys/k.gpg",
        })];
        let accounts = inspectah_collect::accounts::index_host_accounts(&screened);
        let ownership = OwnershipRecorder::new();

        let mut snapshot = collect_shared(
            &source,
            &screened,
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
            &accounts,
            &ownership,
        )
        .state
        .snapshot;
        assert!(snapshot.ownership.is_none(), "finished only once, later");
        inspectah_collect::inspectors::nonrpm::scan_unmanaged_files(
            &screened,
            &ownership,
            &[],
            &[],
            &mut Vec::new(),
        );
        finish_ownership(&mut snapshot, &screened, &accounts, ownership);

        // `/opt/keys` is a link on the host, which the walk records, but
        // the stager writes a plain directory above the key.
        assert_eq!(
            ownership_paths(&snapshot),
            vec!["/opt/app/run", "/opt/keys/k.gpg"]
        );
        let paths = &snapshot.ownership.as_ref().expect("section").paths;
        let inspectah_core::types::ownership::PathRecord::File {
            host: inspectah_core::types::ownership::Ownership::Recorded { owner, .. },
            ..
        } = &paths[&Destination::new("/opt/app/run").expect("valid")]
        else {
            panic!("the unmanaged file is recorded: {paths:?}");
        };
        assert!(
            matches!(
                owner,
                inspectah_core::types::ownership::AccountRef::Named { id: 1001, .. }
            ),
            "{owner:?}"
        );
        let log = exec.command_log();
        assert_eq!(
            log.iter().filter(|c| *c == "getent passwd").count(),
            1,
            "one account index per scan"
        );
    }

    /// T23 through the real inspectors and cross-inspector finalization:
    /// a config entry the units section shadows and one a repository
    /// shadows are inventory, and both keep their `0640` records.
    #[test]
    fn test_shadowed_config_entries_keep_their_ownership() {
        use inspectah_collect::inspectors::units::UnitsInspector;
        use inspectah_core::types::config::ConfigShadow;
        use inspectah_core::types::ownership::{Mode, Ownership, PathRecord};
        const DROP_IN: &str = "/etc/systemd/system/httpd.service.d/override.conf";
        const REPO: &str = "/etc/yum.repos.d/custom.repo";
        let ok = |stdout: &str| ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        };
        let exec = build_test_mock()
            .with_command(
                "systemctl list-unit-files --no-pager",
                ok("UNIT FILE STATE PRESET\nhttpd.service disabled disabled\n\n1 unit files listed.\n"),
            )
            .with_file("/usr/lib/systemd/system/httpd.service", "[Unit]\n")
            .with_dir("/usr/lib/systemd/system-preset", vec!["90-default.preset"])
            .with_file("/usr/lib/systemd/system-preset/90-default.preset", "disable *\n")
            .with_dir("/etc", vec!["systemd", "yum.repos.d"])
            .with_dir("/etc/systemd", vec!["system"])
            .with_dir("/etc/systemd/system", vec!["httpd.service.d"])
            .with_dir("/etc/systemd/system/httpd.service.d", vec!["override.conf"])
            .with_file(DROP_IN, "[Service]\nLimitNOFILE=65535\n")
            .with_file_mode(DROP_IN, 0o100_640)
            .with_dir("/etc/yum.repos.d", vec!["custom.repo"])
            .with_file(REPO, "[custom]\nname=Custom\nbaseurl=https://repo.example.com/\n")
            .with_file_mode(REPO, 0o100_640);
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(RpmInspector::new()),
            Box::new(UnitsInspector::new()),
            Box::new(ConfigInspector::new()),
        ];
        let snapshot = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        )
        .state
        .snapshot;

        let config = snapshot.config.as_ref().expect("a config section");
        let shadow_of = |path: &str| {
            config
                .files
                .iter()
                .find(|f| f.path == path)
                .unwrap_or_else(|| panic!("{path} is a config entry: {:?}", config.files))
                .shadowed_by
                .clone()
        };
        assert_eq!(shadow_of(DROP_IN), Some(ConfigShadow::Units));
        assert_eq!(shadow_of(REPO), Some(ConfigShadow::Repositories));
        let paths = &snapshot.ownership.as_ref().expect("section").paths;
        for path in [DROP_IN, REPO] {
            let PathRecord::File {
                host: Ownership::Recorded { mode, .. },
                clamp: None,
            } = &paths[&Destination::new(path).expect("valid")]
            else {
                panic!("{path}: {paths:?}");
            };
            assert_eq!(*mode, Mode::new(0o640).expect("in range"), "{path}");
        }
    }

    // --- Redaction hints wiring tests ---

    /// Mock inspector that returns Ok with redaction hints.
    struct HintingInspector;
    impl Inspector for HintingInspector {
        fn id(&self) -> InspectorId {
            InspectorId::Units
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            _ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            Ok(InspectorOutput {
                section: SectionData::Units(Default::default()),
                warnings: vec![],
                redaction_hints: vec![RedactionHint {
                    path: "/etc/systemd/system/app.service.d/env.conf".into(),
                    reason: "Environment variable DB_PASSWORD may contain a secret".into(),
                    confidence: Some(Confidence::Medium),
                }],
            })
        }
    }

    /// Mock inspector that returns Degraded with redaction hints in partial output.
    struct DegradedWithHintsInspector;
    impl Inspector for DegradedWithHintsInspector {
        fn id(&self) -> InspectorId {
            InspectorId::KernelBoot
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            _ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            Err(InspectorError::Degraded {
                partial: Box::new(InspectorOutput {
                    section: SectionData::KernelBoot(Default::default()),
                    warnings: vec![],
                    redaction_hints: vec![RedactionHint {
                        path: "/proc/cmdline".into(),
                        reason: "kernel cmdline contains password=".into(),
                        confidence: Some(Confidence::High),
                    }],
                }),
                reason: "partial data".into(),
            })
        }
    }

    #[test]
    fn test_hints_wired_from_ok_inspector() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(HintingInspector)];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        assert_eq!(
            pipeline.state.snapshot.redaction_hints.len(),
            1,
            "redaction hints from Ok inspector must be wired to snapshot"
        );
        assert!(
            pipeline.state.snapshot.redaction_hints[0]
                .reason
                .contains("DB_PASSWORD"),
            "hint content must be preserved"
        );
    }

    #[test]
    fn test_hints_wired_from_degraded_inspector() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(RpmInspector::new()),
            Box::new(DegradedWithHintsInspector),
        ];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        assert_eq!(
            pipeline.state.snapshot.redaction_hints.len(),
            1,
            "redaction hints from Degraded inspector's partial output must be wired to snapshot"
        );
        assert!(
            pipeline.state.snapshot.redaction_hints[0]
                .reason
                .contains("password="),
            "hint content must be preserved from degraded output"
        );
    }

    // --- Wave 2 classifier and dispatch tests ---

    #[test]
    fn test_is_wave2_classifier() {
        // Wave 1: RPM and Subscription (standalone, no dependencies)
        assert!(!is_wave2(InspectorId::Rpm));
        assert!(!is_wave2(InspectorId::Subscription));

        // All others are wave 2
        assert!(is_wave2(InspectorId::Units));
        assert!(is_wave2(InspectorId::Storage));
        assert!(is_wave2(InspectorId::KernelBoot));
        assert!(is_wave2(InspectorId::Network));
        assert!(is_wave2(InspectorId::Containers));
        assert!(is_wave2(InspectorId::UsersGroups));
        assert!(is_wave2(InspectorId::ScheduledTasks));
        assert!(is_wave2(InspectorId::Config));
        assert!(is_wave2(InspectorId::Selinux));
        assert!(is_wave2(InspectorId::NonRpmSoftware));
    }

    /// Mock Wave 2 inspector that records whether it received rpm_state.
    /// Returns Ok with a ScheduledTasks section, capturing the rpm_state
    /// presence in a thread-safe flag.
    struct Wave2ProbeInspector {
        received_rpm_state: std::sync::Arc<std::sync::Mutex<Option<bool>>>,
    }

    impl Wave2ProbeInspector {
        fn new() -> (Self, std::sync::Arc<std::sync::Mutex<Option<bool>>>) {
            let flag = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                Self {
                    received_rpm_state: flag.clone(),
                },
                flag,
            )
        }
    }

    impl Inspector for Wave2ProbeInspector {
        fn id(&self) -> InspectorId {
            InspectorId::ScheduledTasks
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            let has_state = ctx.rpm_state.is_some();
            *self.received_rpm_state.lock().unwrap() = Some(has_state);

            if let Some(rpm_state) = ctx.rpm_state {
                // Verify the rpm_state has actual data when present
                if !rpm_state.installed_packages().is_empty() {
                    Ok(InspectorOutput {
                        section: SectionData::ScheduledTasks(Default::default()),
                        warnings: vec![],
                        redaction_hints: vec![],
                    })
                } else {
                    Ok(InspectorOutput {
                        section: SectionData::ScheduledTasks(Default::default()),
                        warnings: vec![Warning {
                            inspector: "ScheduledTasks".into(),
                            message: "rpm_state present but empty".into(),
                            severity: Some(WarningSeverity::Info),
                            ..Default::default()
                        }],
                        redaction_hints: vec![],
                    })
                }
            } else {
                Err(InspectorError::Failed {
                    reason: "rpm_state is None — RPM failed".into(),
                })
            }
        }
    }

    #[test]
    fn test_wave2_receives_rpm_state() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };

        let (probe, flag) = Wave2ProbeInspector::new();
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(probe)];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        // The probe should have been called (it's a Wave 2 inspector)
        let received = flag.lock().unwrap();
        assert_eq!(
            *received,
            Some(true),
            "Wave 2 inspector must receive rpm_state when RPM succeeds"
        );

        // ScheduledTasks section should be routed
        assert!(
            pipeline.state.snapshot.scheduled_tasks.is_some(),
            "Wave 2 inspector output must be routed to snapshot"
        );
    }

    #[test]
    fn test_wave2_receives_none_when_rpm_fails() {
        // Mock executor that returns empty rpm output -> RPM inspector fails
        let exec = MockExecutor::new().with_command(
            "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
            ExecResult {
                stdout: "".into(),
                exit_code: 0,
                ..Default::default()
            },
        );
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };

        let (probe, flag) = Wave2ProbeInspector::new();
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(probe)];
        let _pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        // The probe should have received None (RPM failed)
        let received = flag.lock().unwrap();
        assert_eq!(
            *received,
            Some(false),
            "Wave 2 inspector must receive rpm_state=None when RPM fails"
        );
    }

    #[test]
    fn test_rpm_state_populated_with_packages() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };

        // Use a probe to verify rpm_state contents
        let (probe, _flag) = Wave2ProbeInspector::new();
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(probe)];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        // RPM section should be present with packages
        let rpm = pipeline.state.snapshot.rpm.as_ref().unwrap();
        assert_eq!(rpm.packages_added.len(), 2, "RPM should have 2 packages");

        // ScheduledTasks should succeed (rpm_state was populated)
        assert!(
            pipeline.state.snapshot.scheduled_tasks.is_some(),
            "Wave 2 inspector should succeed with populated rpm_state"
        );
    }

    // -----------------------------------------------------------------------
    // Regression: live collect path populates owned_paths from file ownership
    // -----------------------------------------------------------------------

    /// Mock Wave 2 inspector that captures the full RpmState for assertion.
    struct OwnershipProbeInspector {
        captured: std::sync::Arc<std::sync::Mutex<Option<RpmState>>>,
    }

    impl OwnershipProbeInspector {
        fn new() -> (Self, std::sync::Arc<std::sync::Mutex<Option<RpmState>>>) {
            let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
            (
                Self {
                    captured: captured.clone(),
                },
                captured,
            )
        }
    }

    impl Inspector for OwnershipProbeInspector {
        fn id(&self) -> InspectorId {
            InspectorId::ScheduledTasks
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            &[SourceSystemKind::PackageBased]
        }
        fn inspect(
            &self,
            ctx: &InspectionContext<'_>,
            _progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            if let Some(rpm_state) = ctx.rpm_state {
                *self.captured.lock().unwrap() = Some(rpm_state.clone());
                Ok(InspectorOutput {
                    section: SectionData::ScheduledTasks(Default::default()),
                    warnings: vec![],
                    redaction_hints: vec![],
                })
            } else {
                Err(InspectorError::Failed {
                    reason: "rpm_state is None".into(),
                })
            }
        }
    }

    /// Build a MockExecutor with RPM data including file ownership for
    /// end-to-end regression testing.
    fn build_ownership_mock() -> MockExecutor {
        let rpm_qa_output = "\
0:bash-5.2.26-3.el9.x86_64
0:httpd-2.4.57-5.el9.x86_64
0:cronie-1.5.7-8.el9.x86_64
0:pam-1.5.1-14.el9.x86_64
";
        // File ownership: sentinel format (@@name header + paths).
        // Includes /etc paths (for owned_paths) and non-/etc (filtered out).
        let file_ownership_output = "\
@@bash
/etc/profile.d/bash_completion.sh
/usr/bin/bash
@@httpd
/etc/httpd/conf/httpd.conf
/etc/httpd/conf.d/ssl.conf
/usr/sbin/httpd
@@cronie
/etc/cron.d/0hourly
/etc/cron.daily/logrotate
/usr/sbin/crond
@@pam
/etc/pam.d/system-auth
/etc/pam.d/password-auth
/etc/security/limits.conf
";
        MockExecutor::new()
            .with_command(
                "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
                ExecResult {
                    stdout: rpm_qa_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]",
                ExecResult {
                    stdout: file_ownership_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
    }

    #[test]
    fn test_collect_populates_owned_paths_from_file_ownership() {
        let exec = build_ownership_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };

        let (probe, captured) = OwnershipProbeInspector::new();
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(probe)];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        // RPM section should contain file_ownership data
        let rpm = pipeline
            .state
            .snapshot
            .rpm
            .as_ref()
            .expect("RPM section present");
        assert!(
            !rpm.file_ownership.is_empty(),
            "file_ownership must be populated in production path"
        );

        // Wave 2 probe should have received populated RpmState
        let rpm_state = captured
            .lock()
            .unwrap()
            .clone()
            .expect("OwnershipProbe must receive RpmState");

        // owned_paths should contain /etc paths only
        assert!(
            rpm_state.is_rpm_owned(std::path::Path::new("/etc/httpd/conf/httpd.conf")),
            "httpd config must be RPM-owned"
        );
        assert!(
            rpm_state.is_rpm_owned(std::path::Path::new("/etc/cron.d/0hourly")),
            "cronie cron file must be RPM-owned"
        );
        assert!(
            rpm_state.is_rpm_owned(std::path::Path::new("/etc/pam.d/system-auth")),
            "pam config must be RPM-owned"
        );
        assert!(
            rpm_state.is_rpm_owned(std::path::Path::new("/etc/profile.d/bash_completion.sh")),
            "bash profile script must be RPM-owned"
        );

        // Non-/etc paths should NOT be in owned_paths
        assert!(
            !rpm_state.is_rpm_owned(std::path::Path::new("/usr/bin/bash")),
            "/usr paths must not be in owned_paths"
        );
        assert!(
            !rpm_state.is_rpm_owned(std::path::Path::new("/usr/sbin/httpd")),
            "/usr paths must not be in owned_paths"
        );

        // path_to_package should map /etc paths to correct package indices
        let httpd_pkg = rpm_state
            .package_for_path(std::path::Path::new("/etc/httpd/conf/httpd.conf"))
            .expect("httpd config must map to a package");
        assert_eq!(httpd_pkg.name, "httpd");

        let cronie_pkg = rpm_state
            .package_for_path(std::path::Path::new("/etc/cron.d/0hourly"))
            .expect("cronie cron must map to a package");
        assert_eq!(cronie_pkg.name, "cronie");

        let pam_pkg = rpm_state
            .package_for_path(std::path::Path::new("/etc/pam.d/system-auth"))
            .expect("pam config must map to a package");
        assert_eq!(pam_pkg.name, "pam");

        // Unowned path should return None
        assert!(
            rpm_state
                .package_for_path(std::path::Path::new("/etc/custom/app.conf"))
                .is_none()
        );
    }

    #[test]
    fn test_rpm_va_package_attribution_from_file_ownership() {
        // Build mock with rpm -Va output AND file ownership data,
        // then verify that extract_rpm_state populates RpmVaEntry.package.
        let rpm_qa_output = "\
0:httpd-2.4.57-5.el9.x86_64
0:bash-5.2.26-3.el9.x86_64
";
        let file_ownership_output = "\
@@httpd
/etc/httpd/conf/httpd.conf
/usr/sbin/httpd
@@bash
/etc/profile.d/bash_completion.sh
";
        let exec = MockExecutor::new()
            .with_command(
                "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
                ExecResult {
                    stdout: rpm_qa_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]",
                ExecResult {
                    stdout: file_ownership_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "rpm -Va",
                ExecResult {
                    stdout: "S.5....T.  c /etc/httpd/conf/httpd.conf\n".into(),
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };

        let (probe, captured) = OwnershipProbeInspector::new();
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(probe)];
        let _pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );

        let rpm_state = captured
            .lock()
            .unwrap()
            .clone()
            .expect("probe must capture RpmState");

        // rpm -Va entry for httpd.conf should have package attribution
        let httpd_va = rpm_state
            .verification_results()
            .expect("rpm -Va ran to the end")
            .iter()
            .find(|v| v.path == "/etc/httpd/conf/httpd.conf")
            .expect("httpd.conf should be in verification results");
        assert_eq!(
            httpd_va.package.as_deref(),
            Some("httpd"),
            "RpmVaEntry.package should be populated from file ownership"
        );
    }

    // -----------------------------------------------------------------------
    // End-to-end: RPM + Config inspectors through collect pipeline
    // -----------------------------------------------------------------------

    /// Build a MockExecutor that satisfies both RpmInspector and ConfigInspector,
    /// with a mix of RPM-owned and unowned files in /etc.
    fn build_e2e_config_mock() -> MockExecutor {
        let rpm_qa_output = "\
0:setup-2.13.7-10.el9.noarch
0:bash-5.2.26-3.el9.x86_64
0:httpd-2.4.57-5.el9.x86_64
";
        // File ownership: setup owns /etc/bashrc, /etc/profile, /etc/hosts, /etc/services.
        // httpd owns /etc/httpd/conf/httpd.conf.
        // bash owns /etc/profile.d/bash_completion.sh.
        // Non-/etc paths are included but should be filtered to owned_paths.
        let file_ownership_output = "\
@@setup
/etc/bashrc
/etc/profile
/etc/hosts
/etc/services
@@httpd
/etc/httpd/conf/httpd.conf
/usr/sbin/httpd
@@bash
/etc/profile.d/bash_completion.sh
/usr/bin/bash
";
        MockExecutor::new()
            // RPM package query
            .with_command(
                "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n",
                ExecResult {
                    stdout: rpm_qa_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // RPM file ownership query
            .with_command(
                "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]",
                ExecResult {
                    stdout: file_ownership_output.into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // /etc directory tree: mix of RPM-owned and unowned files
            .with_dir(
                "/etc",
                vec![
                    "bashrc",
                    "profile",
                    "hosts",
                    "services",
                    "httpd",
                    "profile.d",
                    "custom-app.conf",
                    "myapp",
                ],
            )
            .with_dir("/etc/httpd", vec!["conf"])
            .with_dir("/etc/httpd/conf", vec!["httpd.conf"])
            .with_dir("/etc/profile.d", vec!["bash_completion.sh"])
            .with_dir("/etc/myapp", vec!["config.yaml"])
            // RPM-owned files (should be filtered OUT of config output)
            .with_file("/etc/bashrc", "# /etc/bashrc\n")
            .with_file("/etc/profile", "# /etc/profile\n")
            .with_file("/etc/hosts", "127.0.0.1 localhost\n")
            .with_file("/etc/services", "# /etc/services\n")
            .with_file("/etc/httpd/conf/httpd.conf", "ServerRoot /etc/httpd\n")
            .with_file("/etc/profile.d/bash_completion.sh", "# bash completion\n")
            // Genuinely unowned files (should REMAIN in config output)
            .with_file("/etc/custom-app.conf", "setting=value\n")
            .with_file("/etc/myapp/config.yaml", "key: value\n")
            // dnf history (config inspector needs this for orphan detection)
            .with_command(
                "dnf history list --reverse",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            )
    }

    #[test]
    fn test_e2e_config_filters_rpm_owned_files() {
        let exec = build_e2e_config_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };

        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(RpmInspector::new()),
            Box::new(ConfigInspector::new()),
        ];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
        );
        let snap = &pipeline.state.snapshot;

        // RPM section must be present (Wave 1 succeeded)
        assert!(snap.rpm.is_some(), "RPM section must be populated");
        let rpm = snap.rpm.as_ref().unwrap();
        assert!(
            !rpm.file_ownership.is_empty(),
            "file_ownership must be populated for owned_paths extraction"
        );

        // Config section must be present (Wave 2 succeeded)
        assert!(snap.config.is_some(), "Config section must be populated");
        let config = snap.config.as_ref().unwrap();

        // Collect paths and kinds for assertions
        let config_paths: Vec<&str> = config.files.iter().map(|f| f.path.as_str()).collect();

        // RPM-owned files must NOT appear (they should be filtered by is_rpm_owned)
        assert!(
            !config_paths.contains(&"/etc/bashrc"),
            "/etc/bashrc is RPM-owned (setup) — must not appear as Unowned"
        );
        assert!(
            !config_paths.contains(&"/etc/profile"),
            "/etc/profile is RPM-owned (setup) — must not appear as Unowned"
        );
        assert!(
            !config_paths.contains(&"/etc/hosts"),
            "/etc/hosts is RPM-owned (setup) — must not appear as Unowned"
        );
        assert!(
            !config_paths.contains(&"/etc/services"),
            "/etc/services is RPM-owned (setup) — must not appear as Unowned"
        );
        assert!(
            !config_paths.contains(&"/etc/httpd/conf/httpd.conf"),
            "/etc/httpd/conf/httpd.conf is RPM-owned (httpd) — must not appear as Unowned"
        );
        assert!(
            !config_paths.contains(&"/etc/profile.d/bash_completion.sh"),
            "/etc/profile.d/bash_completion.sh is RPM-owned (bash) — must not appear as Unowned"
        );

        // Genuinely unowned files MUST appear with kind Unowned
        let custom_app = config
            .files
            .iter()
            .find(|f| f.path == "/etc/custom-app.conf")
            .expect("/etc/custom-app.conf must appear as unowned");
        assert_eq!(
            custom_app.kind,
            ConfigFileKind::Unowned,
            "custom-app.conf must be classified as Unowned"
        );

        let myapp_config = config
            .files
            .iter()
            .find(|f| f.path == "/etc/myapp/config.yaml")
            .expect("/etc/myapp/config.yaml must appear as unowned");
        assert_eq!(
            myapp_config.kind,
            ConfigFileKind::Unowned,
            "myapp/config.yaml must be classified as Unowned"
        );

        // Only unowned files should be in the output
        assert_eq!(
            config.files.len(),
            2,
            "only the 2 genuinely unowned files should appear (not the 6 RPM-owned ones)"
        );
    }

    // --- Inspector lifecycle event tests ---

    #[test]
    fn test_collect_emits_inspector_lifecycle_events() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let progress = VecProgress::new();
        let inspectors: Vec<Box<dyn Inspector>> = vec![Box::new(RpmInspector::new())];
        let _pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &progress,
            &AtomicBool::new(false),
        );

        let events = progress.events();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ProgressEvent::InspectorStarted(InspectorId::Rpm))),
            "must emit InspectorStarted for Rpm"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                ProgressEvent::InspectorFinished {
                    id: InspectorId::Rpm,
                    outcome: InspectorOutcome::Complete
                }
            )),
            "must emit InspectorFinished/Complete for Rpm"
        );
    }

    #[test]
    fn test_collect_emits_skipped_for_inapplicable() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let progress = VecProgress::new();
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(SkippedInspector)];
        let _pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &progress,
            &AtomicBool::new(false),
        );

        let events = progress.events();
        assert!(
            events.iter().any(|e| matches!(
                e,
                ProgressEvent::InspectorFinished {
                    id: InspectorId::Storage,
                    outcome: InspectorOutcome::Skipped { .. }
                }
            )),
            "must emit InspectorFinished/Skipped for SkippedInspector"
        );
    }

    #[test]
    fn test_collect_emits_failed_outcome() {
        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let progress = VecProgress::new();
        let inspectors: Vec<Box<dyn Inspector>> =
            vec![Box::new(RpmInspector::new()), Box::new(FailingInspector)];
        let _pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &progress,
            &AtomicBool::new(false),
        );

        let events = progress.events();
        assert!(
            events.iter().any(|e| matches!(
                e,
                ProgressEvent::InspectorFinished {
                    id: InspectorId::Config,
                    outcome: InspectorOutcome::Failed { .. }
                }
            )),
            "must emit InspectorFinished/Failed for FailingInspector"
        );
    }

    // --- SIGINT cancellation tests ---

    /// RPM inspector wrapper that sets a cancellation flag after completing.
    /// This simulates SIGINT arriving between wave 1 and wave 2.
    struct CancellingRpmInspector {
        inner: RpmInspector,
        flag: std::sync::Arc<AtomicBool>,
    }

    impl CancellingRpmInspector {
        fn new(flag: std::sync::Arc<AtomicBool>) -> Self {
            Self {
                inner: RpmInspector::new(),
                flag,
            }
        }
    }

    impl Inspector for CancellingRpmInspector {
        fn id(&self) -> InspectorId {
            InspectorId::Rpm
        }
        fn applicable_to(&self) -> &[SourceSystemKind] {
            self.inner.applicable_to()
        }
        fn inspect(
            &self,
            ctx: &InspectionContext<'_>,
            progress: &dyn ProgressSink,
        ) -> Result<InspectorOutput, InspectorError> {
            let result = self.inner.inspect(ctx, progress);
            // Simulate SIGINT arriving right after wave 1 completes
            self.flag.store(true, Ordering::SeqCst);
            result
        }
    }

    #[test]
    fn test_collect_skips_wave2_when_cancelled_between_waves() {
        use inspectah_collect::inspectors::units::UnitsInspector;

        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let progress = VecProgress::new();

        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(CancellingRpmInspector::new(cancelled.clone())),
            Box::new(UnitsInspector::new()),
        ];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &progress,
            &cancelled,
        );

        // RPM completed in wave 1 (before flag was set)
        assert!(
            pipeline.state.snapshot.rpm.is_some(),
            "RPM ran in wave 1 before cancellation — must have data"
        );

        // Services is wave 2 — should have been skipped due to cancellation
        assert!(
            pipeline.state.snapshot.units.is_none(),
            "Services is wave 2 — must be skipped when cancelled between waves"
        );

        // collect() no longer emits Interrupted — the CLI layer handles
        // that for inspectors whose sections are absent from the snapshot.
        // Verify no InspectorStarted was emitted for Services (never spawned).
        let events = progress.events();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ProgressEvent::InspectorStarted(InspectorId::Units))),
            "Services should not have been started when cancelled between waves"
        );
    }

    #[test]
    fn test_collect_no_cancellation_runs_normally() {
        use inspectah_collect::inspectors::units::UnitsInspector;

        let exec = build_test_mock();
        let source = SourceSystem::PackageBased {
            os_release: test_os_release(),
        };
        let cancelled = AtomicBool::new(false);
        let progress = VecProgress::new();

        let inspectors: Vec<Box<dyn Inspector>> = vec![
            Box::new(RpmInspector::new()),
            Box::new(UnitsInspector::new()),
        ];
        let pipeline = collect(
            &source,
            &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            &inspectors,
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &progress,
            &cancelled,
        );

        // Both waves should complete normally
        assert!(
            pipeline.state.snapshot.rpm.is_some(),
            "RPM must complete when not cancelled"
        );

        // No Interrupted events should be emitted
        let events = progress.events();
        assert!(
            !events.iter().any(|e| matches!(
                e,
                ProgressEvent::InspectorFinished {
                    outcome: InspectorOutcome::Interrupted,
                    ..
                }
            )),
            "no Interrupted events when not cancelled"
        );
    }
}

#[cfg(test)]
mod finalize_tests {
    use super::*;
    use inspectah_core::types::AdvisoryType;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::finding::ShadowType;
    use inspectah_core::types::units::{SystemdDropIn, UnitSection};
    use inspectah_core::types::{Disposition, ReportAdvisory};

    fn only_entry(snap: &InspectionSnapshot) -> &ConfigFileEntry {
        &snap.config.as_ref().expect("config section").files[0]
    }

    const DROP_IN: &str = "/etc/systemd/system/httpd.service.d/limits.conf";

    /// A service-owned config path with the given disposition.
    fn service_owned_snapshot(disposition: Disposition) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "httpd.service".into(),
                path: DROP_IN.into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: DROP_IN.into(),
                disposition,
                ..Default::default()
            }],
        });
        snap
    }

    #[test]
    fn an_actionable_service_owned_path_becomes_inventory() {
        let mut snap = service_owned_snapshot(Disposition::included());
        finalize_cross_inspector(&mut snap);
        let entry = only_entry(&snap);
        assert_eq!(entry.shadowed_by, Some(ConfigShadow::Units));
        assert!(entry.disposition.is_inventory());
    }

    /// An advisory is the walker's warning that the file points outside
    /// `/etc`, and it lives in the same field the shadow would overwrite.
    /// Shadowing it would buy nothing, since an advisory entry is already
    /// never materialized, and would cost the operator the warning.
    #[test]
    fn an_advisory_service_owned_path_keeps_its_advisory() {
        let mut snap = service_owned_snapshot(Disposition::Informational {
            advisory: Some(ReportAdvisory::new(
                AdvisoryType::CrossTreeSymlink,
                "symlink crosses into /var",
            )),
        });
        finalize_cross_inspector(&mut snap);
        let entry = only_entry(&snap);
        assert!(
            entry.disposition.is_advisory(),
            "the advisory must survive the shadow pass, got {:?}",
            entry.disposition
        );
        assert_eq!(
            entry.shadowed_by, None,
            "an entry that is not shadowed must not claim to be"
        );
    }

    /// `units.drop_ins` holds full unit shadows as well as
    /// `*.service.d/*.conf`, which is why the variant is named for the
    /// owning set rather than for the field.
    #[test]
    fn a_full_unit_shadow_is_service_owned_too() {
        const FULL_SHADOW: &str = "/etc/systemd/system/custom.service";
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn {
                unit: "custom.service".into(),
                path: FULL_SHADOW.into(),
                shadow_type: Some(ShadowType::FullShadow),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: FULL_SHADOW.into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });

        finalize_cross_inspector(&mut snap);

        assert_eq!(only_entry(&snap).shadowed_by, Some(ConfigShadow::Units));
    }

    /// The pass follows the drop-in list, not a unit kind: a drop-in of a
    /// socket, of a `.device`, and under a name that does not parse each
    /// shadows the config entry at its path.
    #[test]
    fn a_drop_in_of_any_kind_shadows_its_config_entry() {
        for unit in ["cockpit.socket", "dev-sda.device", "foo.servic"] {
            let path = format!("/etc/systemd/system/{unit}.d/override.conf");
            let mut snap = InspectionSnapshot::new();
            snap.units = Some(UnitSection {
                drop_ins: vec![SystemdDropIn {
                    unit: unit.into(),
                    path: path.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            snap.config = Some(ConfigSection {
                withheld: Vec::new(),
                files: vec![ConfigFileEntry {
                    path,
                    disposition: Disposition::included(),
                    ..Default::default()
                }],
            });

            finalize_cross_inspector(&mut snap);

            assert_eq!(
                only_entry(&snap).shadowed_by,
                Some(ConfigShadow::Units),
                "{unit}"
            );
            assert!(only_entry(&snap).disposition.is_inventory(), "{unit}");
        }
    }

    const REPO: &str = "/etc/yum.repos.d/custom.repo";

    /// A host with a repo file and its config twin, and no units section,
    /// so the units pass returns early.
    fn repo_owned_snapshot() -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.rpm = Some(inspectah_core::types::rpm::RpmSection {
            repo_files: vec![inspectah_core::types::rpm::RepoFile {
                path: REPO.into(),
                content: "[custom]\nbaseurl=https://custom.example/\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: REPO.into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        snap
    }

    #[test]
    fn the_repo_pass_runs_where_the_units_pass_returns_early() {
        let mut snap = repo_owned_snapshot();
        assert!(snap.units.is_none());
        finalize_cross_inspector(&mut snap);
        let entry = only_entry(&snap);
        assert_eq!(entry.shadowed_by, Some(ConfigShadow::Repositories));
        assert!(entry.disposition.is_inventory());
    }

    #[test]
    fn the_units_pass_runs_where_the_repo_pass_returns_early() {
        let mut snap = service_owned_snapshot(Disposition::included());
        assert!(snap.rpm.is_none());
        finalize_cross_inspector(&mut snap);
        assert_eq!(only_entry(&snap).shadowed_by, Some(ConfigShadow::Units));
    }

    /// An empty `path` is not a match for every config entry that also
    /// has one. The services inspector writes `path` from a real
    /// `read_dir` result, but a merged or hand-edited snapshot need not.
    #[test]
    fn an_empty_drop_in_path_shadows_nothing() {
        let mut snap = InspectionSnapshot::new();
        snap.units = Some(UnitSection {
            drop_ins: vec![SystemdDropIn::default()],
            ..Default::default()
        });
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: String::new(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });

        finalize_cross_inspector(&mut snap);

        assert_eq!(only_entry(&snap).shadowed_by, None);
        assert!(only_entry(&snap).disposition.is_included());
    }
}

/// The account dependency pass (spec § 4.4).
#[cfg(test)]
mod account_pass_tests {
    use super::*;
    use inspectah_collect::executor::mock::MockExecutor;
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::traits::progress::NullProgress;
    use inspectah_core::types::Disposition;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::nonrpm::UnmanagedFileSection;
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::ownership::{GroupLookup, Mode};

    /// The query the unmanaged walk reads RPM ownership with. Without an
    /// answer, or with an empty one, it skips the walk, as on a host whose
    /// rpmdb is unreadable.
    const OWNED_SET_QUERY: &str = "rpm --query --all --qf [%{FILESTATES} %{FILENAMES}\\n]";

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        }
    }

    /// `getent`'s answer for a key NSS does not hold.
    fn not_found() -> ExecResult {
        ExecResult {
            exit_code: 2,
            ..Default::default()
        }
    }

    /// A host whose NSS lists root, `appsvc` (primary group
    /// `appsvc`), `appgrp`, and `sysd`, whose primary gid 4242 has
    /// no name. Any other key is a miss.
    fn host() -> MockExecutor {
        MockExecutor::new()
            .with_command(
                "getent passwd",
                ok("root:x:0:0:root:/root:/bin/bash\n\
                    appsvc:x:1001:1001::/opt/app:/sbin/nologin\n\
                    sysd:x:990:4242::/:/sbin/nologin\n"),
            )
            .with_command(
                "getent group",
                ok("root:x:0:\nappsvc:x:1001:\nappgrp:x:1002:\n"),
            )
            .with_command_prefix("getent passwd ", not_found())
            .with_command_prefix("getent group ", not_found())
    }

    fn name(text: &str) -> AccountName {
        AccountName::parse(text).expect("valid name")
    }

    fn named(text: &str, id: u32) -> AccountRef {
        AccountRef::Named {
            name: name(text),
            id,
        }
    }

    fn recorded(owner: AccountRef, group: AccountRef) -> Ownership {
        Ownership::Recorded {
            owner,
            group,
            mode: Mode::new(0o644).expect("valid mode"),
        }
    }

    fn file(owner: AccountRef, group: AccountRef) -> PathRecord {
        PathRecord::File {
            host: recorded(owner, group),
            clamp: None,
        }
    }

    fn dest(path: &str) -> Destination {
        Destination::new(path).expect("valid destination")
    }

    /// The fragment's lines: one naming `appsvc:appgrp`, one by
    /// number, one whose user `AccountName` refuses, one with `-`.
    const FRAGMENT: &str = "\
# appsvc runtime directories
d /run/appsvc 0750 appsvc appgrp -
d /run/numeric 0750 1234 5678 -
d /run/refused 0750 machine$ - -
";

    fn config_entry(path: &str, content: &str) -> ConfigFileEntry {
        ConfigFileEntry {
            path: path.into(),
            content: content.into(),
            disposition: Disposition::informational(),
            ..Default::default()
        }
    }

    fn fill(
        section: &mut OwnershipSection,
        snapshot: &InspectionSnapshot,
        exec: &MockExecutor,
    ) -> Vec<Warning> {
        let accounts = inspectah_collect::accounts::index_host_accounts(exec);
        fill_ownership_accounts(section, snapshot, exec, &accounts)
    }

    fn names<V>(map: &std::collections::BTreeMap<AccountName, V>) -> Vec<&str> {
        map.keys().map(AccountName::as_str).collect()
    }

    fn found_user<'a>(section: &'a OwnershipSection, user: &str) -> &'a HostUser {
        match section.users.get(&name(user)) {
            Some(UserLookup::Found(host)) => host,
            other => panic!("{user} is found, not {other:?}: {:?}", section.users),
        }
    }

    fn assert_found_group(section: &OwnershipSection, group: &str) {
        assert!(
            matches!(
                section.groups.get(&name(group)),
                Some(GroupLookup::Found(_))
            ),
            "{group} is found: {:?}",
            section.groups
        );
    }

    /// Every found user's primary group, when named, is in `groups`.
    fn assert_primary_groups_recorded(section: &OwnershipSection) {
        for (user, lookup) in &section.users {
            if let UserLookup::Found(host) = lookup
                && let AccountRef::Named { name, .. } = &host.primary_group
            {
                assert!(
                    section.groups.contains_key(name),
                    "{user:?}'s primary group {name:?} is in groups: {:?}",
                    section.groups
                );
            }
        }
    }

    /// T24 (scan half): a root-owned fragment whose only reference
    /// to `appsvc:appgrp` is a line in its content, from config under
    /// `/etc/tmpfiles.d/` and from an unmanaged file under
    /// `/usr/local/lib/tmpfiles.d/`.
    #[test]
    fn t24_tmpfiles_content_names_accounts() {
        let etc = "/etc/tmpfiles.d/appsvc.conf";
        let local = "/usr/local/lib/tmpfiles.d/appsvc.conf";

        let mut from_config = InspectionSnapshot::new();
        from_config.config = Some(ConfigSection {
            files: vec![
                config_entry(etc, FRAGMENT),
                // Not a fragment systemd reads: its lines name no one.
                config_entry(
                    "/etc/tmpfiles.d/appsvc.conf.rpmsave",
                    "d /x 0755 ghost ghost -\n",
                ),
                config_entry("/etc/app/notes.conf", "d /x 0755 ghost ghost -\n"),
            ],
            withheld: Vec::new(),
        });
        let mut from_unmanaged = InspectionSnapshot::new();
        from_unmanaged.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: local.into(),
                file_type: FileType::Config,
                ..Default::default()
            }],
            ..Default::default()
        });

        for (snapshot, path) in [(&from_config, etc), (&from_unmanaged, local)] {
            let exec = host().with_file(local, FRAGMENT);
            let mut section = OwnershipSection::default();
            section
                .paths
                .insert(dest(path), file(named("root", 0), named("root", 0)));

            let unread = fill(&mut section, snapshot, &exec);

            assert!(unread.is_empty(), "{path}: {unread:?}");
            assert_eq!(names(&section.users), vec!["appsvc", "root"], "{path}");
            assert_eq!(
                names(&section.groups),
                vec!["appgrp", "appsvc", "root"],
                "{path}: appgrp from the line, appsvc as its user's primary group"
            );
            assert_eq!(found_user(&section, "appsvc").uid, 1001, "{path}");
            assert_found_group(&section, "appgrp");
            assert_primary_groups_recorded(&section);
            // Kept per fragment, keyed by the fragment alone: the
            // `.rpmsave` and the file outside the directory are not
            // fragments.
            assert_eq!(
                fragment_accounts(&section),
                vec![appsvc_fragment(path)],
                "{path}"
            );
        }
    }

    /// One recorded line as `(path, user, group, refused user, refused
    /// group)`.
    type Line = (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );

    /// The recorded lines, by fragment.
    fn fragment_accounts(section: &OwnershipSection) -> Vec<(String, Vec<Line>)> {
        let name = |n: &Option<AccountName>| n.as_ref().map(|n| n.as_str().to_string());
        section
            .tmpfiles_accounts
            .iter()
            .map(|(fragment, lines)| {
                let lines = lines
                    .iter()
                    .map(|l| {
                        (
                            l.path.clone(),
                            name(&l.user),
                            name(&l.group),
                            l.refused_user.clone(),
                            l.refused_group.clone(),
                        )
                    })
                    .collect();
                (fragment.as_str().to_string(), lines)
            })
            .collect()
    }

    /// `FRAGMENT`'s recorded lines at `fragment`: the line that names
    /// accounts the export may write, and the one whose user it refuses,
    /// kept as host text. The numeric line and `-` name no account.
    fn appsvc_fragment(fragment: &str) -> (String, Vec<Line>) {
        (
            fragment.to_string(),
            vec![
                (
                    "/run/appsvc".into(),
                    Some("appsvc".into()),
                    Some("appgrp".into()),
                    None,
                    None,
                ),
                (
                    "/run/refused".into(),
                    None,
                    None,
                    Some("machine$".into()),
                    None,
                ),
            ],
        )
    }

    /// Spec § 4.5: the owners and groups the `/var` collector names go
    /// through the same pass as a recorded path's, primary groups
    /// included, without the directories becoming recorded paths.
    #[test]
    fn var_directory_owners_enter_the_account_maps() {
        use inspectah_core::types::storage::{StorageSection, VarDirectory};

        let var_dir = |path: &str, ownership: Ownership| VarDirectory {
            path: path.into(),
            backing: None,
            ownership,
        };
        let mut snapshot = InspectionSnapshot::new();
        snapshot.storage = Some(StorageSection {
            var_directories: vec![
                var_dir(
                    "/var/lib/appsvc",
                    recorded(named("appsvc", 1001), named("appgrp", 1002)),
                ),
                var_dir(
                    "/var/lib/sysd",
                    recorded(
                        named("sysd", 990),
                        AccountRef::Unnamed {
                            id: 4242,
                            host_name: None,
                        },
                    ),
                ),
                var_dir(
                    "/var/lib/orphan",
                    recorded(
                        AccountRef::Unnamed {
                            id: 4321,
                            host_name: None,
                        },
                        AccountRef::Unnamed {
                            id: 4321,
                            host_name: None,
                        },
                    ),
                ),
                var_dir(
                    "/var/lib/unread",
                    Ownership::Unknown {
                        reason: "Permission denied".into(),
                    },
                ),
            ],
            ..Default::default()
        });
        let exec = host();
        let mut section = OwnershipSection::default();

        let unread = fill(&mut section, &snapshot, &exec);

        assert!(unread.is_empty(), "{unread:?}");
        assert!(
            section.paths.is_empty(),
            "/var directories are not recorded paths: {:?}",
            section.paths
        );
        assert_eq!(names(&section.users), vec!["appsvc", "sysd"]);
        assert_eq!(
            names(&section.groups),
            vec!["appgrp", "appsvc"],
            "appgrp from the directory, appsvc as its user's primary group"
        );
        assert_eq!(found_user(&section, "appsvc").uid, 1001);
        assert_found_group(&section, "appgrp");
        assert_primary_groups_recorded(&section);
    }

    const FRAGMENT_LINK: &str = "/usr/local/lib/tmpfiles.d/app.conf";
    const LINKED_TARGET: &str = "/usr/local/share/app/tmpfiles.conf";

    /// An unmanaged fragment that is a link to `../../share/app/tmpfiles.conf`.
    fn fragment_link() -> UnmanagedFile {
        UnmanagedFile {
            path: FRAGMENT_LINK.into(),
            file_type: FileType::Symlink,
            link_target: "../../share/app/tmpfiles.conf".into(),
            ..Default::default()
        }
    }

    fn with_unmanaged(items: Vec<UnmanagedFile>) -> InspectionSnapshot {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.unmanaged_files = Some(UnmanagedFileSection {
            items,
            ..Default::default()
        });
        snapshot
    }

    /// A fragment that links to a carried file outside the fragment
    /// directory names the accounts in the target's content.
    #[test]
    fn a_linked_fragment_names_the_accounts_of_its_carried_target() {
        let snapshot = with_unmanaged(vec![
            fragment_link(),
            UnmanagedFile {
                path: LINKED_TARGET.into(),
                file_type: FileType::Config,
                ..Default::default()
            },
        ]);
        let exec = host().with_file(LINKED_TARGET, FRAGMENT);
        let mut section = OwnershipSection::default();
        section.paths.insert(
            dest(LINKED_TARGET),
            file(named("root", 0), named("root", 0)),
        );

        let unread = fill(&mut section, &snapshot, &exec);

        assert!(unread.is_empty(), "{unread:?}");
        assert_eq!(names(&section.users), vec!["appsvc", "root"]);
        assert_eq!(names(&section.groups), vec!["appgrp", "appsvc", "root"]);
        // Recorded at the link's own path, where systemd reads it.
        assert_eq!(
            fragment_accounts(&section),
            vec![appsvc_fragment(FRAGMENT_LINK)]
        );
    }

    /// A fragment link whose target the image does not hold names no
    /// account, though the host has the target.
    #[test]
    fn a_linked_fragment_whose_target_is_not_carried_names_nothing() {
        let snapshot = with_unmanaged(vec![fragment_link()]);
        let exec = host().with_file(LINKED_TARGET, FRAGMENT);
        let mut section = OwnershipSection::default();

        let unread = fill(&mut section, &snapshot, &exec);

        assert!(unread.is_empty(), "{unread:?}");
        assert!(section.users.is_empty(), "{:?}", section.users);
        assert!(section.groups.is_empty(), "{:?}", section.groups);
        assert!(section.tmpfiles_accounts.is_empty());
    }

    /// An unmanaged fragment linking to `/etc/app/tmpfiles.conf`.
    fn link_into_etc() -> UnmanagedFile {
        UnmanagedFile {
            path: FRAGMENT_LINK.into(),
            file_type: FileType::Symlink,
            link_target: "/etc/app/tmpfiles.conf".into(),
            ..Default::default()
        }
    }

    /// A fragment linking to a carried config entry names the accounts
    /// in the entry's captured content.
    #[test]
    fn a_linked_fragment_names_the_accounts_of_its_carried_config_target() {
        let mut snapshot = with_unmanaged(vec![link_into_etc()]);
        snapshot.config = Some(ConfigSection {
            files: vec![config_entry("/etc/app/tmpfiles.conf", FRAGMENT)],
            withheld: Vec::new(),
        });
        let mut section = OwnershipSection::default();

        let unread = fill(&mut section, &snapshot, &host());

        assert!(unread.is_empty(), "{unread:?}");
        assert_eq!(names(&section.users), vec!["appsvc"]);
        assert_eq!(names(&section.groups), vec!["appgrp", "appsvc"]);
        assert_eq!(
            fragment_accounts(&section),
            vec![appsvc_fragment(FRAGMENT_LINK)]
        );
    }

    /// A fragment linking to a withheld config entry names nothing,
    /// though the host has the file.
    #[test]
    fn a_linked_fragment_whose_config_target_is_withheld_names_nothing() {
        let target = "/etc/app/tmpfiles.conf";
        let mut snapshot = with_unmanaged(vec![link_into_etc()]);
        snapshot.config = Some(ConfigSection {
            files: Vec::new(),
            withheld: vec![inspectah_core::types::machine_state::WithheldConfigEntry {
                path: target.into(),
                kind: inspectah_core::types::config::ConfigFileKind::Unowned,
                package: None,
                member: inspectah_core::types::machine_state::MachineStateMember::MachineId,
                mode: None,
                size: None,
                aggregate: None,
            }],
        });
        let exec = host().with_file(target, FRAGMENT);
        let mut section = OwnershipSection::default();

        let unread = fill(&mut section, &snapshot, &exec);

        assert!(unread.is_empty(), "{unread:?}");
        assert!(section.users.is_empty(), "{:?}", section.users);
        assert!(section.groups.is_empty(), "{:?}", section.groups);
    }

    #[test]
    fn link_targets_resolve_lexically_from_the_link_directory() {
        let cases = [
            (
                "/usr/local/lib/tmpfiles.d/a.conf",
                "../../share/app/t.conf",
                Some("/usr/local/share/app/t.conf"),
            ),
            (
                "/usr/local/lib/tmpfiles.d/a.conf",
                "./b.conf",
                Some("/usr/local/lib/tmpfiles.d/b.conf"),
            ),
            (
                "/usr/local/lib/tmpfiles.d/a.conf",
                "/opt/app//t.conf",
                Some("/opt/app/t.conf"),
            ),
            ("/usr/local/a.conf", "../../../../x", Some("/x")),
            ("/usr/local/a.conf", "", None),
        ];
        for (link, target, resolved) in cases {
            assert_eq!(
                resolve_link_target(link, target).as_deref(),
                resolved,
                "{link} -> {target}"
            );
        }
    }

    /// An unmanaged fragment the pass cannot read is a warning, not
    /// a silent gap.
    #[test]
    fn an_unreadable_unmanaged_fragment_is_a_warning() {
        let local = "/usr/local/lib/tmpfiles.d/appsvc.conf";
        let mut snapshot = InspectionSnapshot::new();
        snapshot.unmanaged_files = Some(UnmanagedFileSection {
            items: vec![UnmanagedFile {
                path: local.into(),
                file_type: FileType::Config,
                ..Default::default()
            }],
            ..Default::default()
        });
        let exec = host().with_file_error(local, std::io::ErrorKind::PermissionDenied);
        let mut section = OwnershipSection::default();

        let unread = fill(&mut section, &snapshot, &exec);

        assert_eq!(unread.len(), 1, "{unread:?}");
        assert_eq!(unread[0].inspector, ACCOUNTS_WARNING_SOURCE);
        assert!(unread[0].message.contains(local), "{}", unread[0].message);
        assert!(section.users.is_empty());
    }

    /// T25 (scan half): a system user whose primary gid has no name
    /// keeps `primary_group: Unnamed`; a tmpfiles name NSS does not
    /// know is `NotFound`.
    #[test]
    fn t25_lookup_gaps() {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            files: vec![config_entry(
                "/etc/tmpfiles.d/gone.conf",
                "d /run/gone 0750 nosuchuser nosuchgroup -\n",
            )],
            withheld: Vec::new(),
        });
        let exec = host();
        let mut section = OwnershipSection::default();
        section.paths.insert(
            dest("/etc/sysd/state.conf"),
            file(named("sysd", 990), named("root", 0)),
        );

        fill(&mut section, &snapshot, &exec);

        let sysd = found_user(&section, "sysd");
        assert_eq!(
            sysd.primary_group,
            AccountRef::Unnamed {
                id: 4242,
                host_name: None
            }
        );
        assert_eq!(
            section.users.get(&name("nosuchuser")),
            Some(&UserLookup::NotFound)
        );
        assert_eq!(
            section.groups.get(&name("nosuchgroup")),
            Some(&GroupLookup::NotFound)
        );
        assert_eq!(
            names(&section.groups),
            vec!["nosuchgroup", "root"],
            "the unnamed gid adds no group"
        );
    }

    /// Every named owner and group of a recorded file or directory
    /// is in the maps; an unnamed one, a symlink and an unread path
    /// add nothing; each found user's primary group is in `groups`.
    #[test]
    fn owners_and_groups_of_records() {
        let exec = host();
        let mut section = OwnershipSection::default();
        section.paths.insert(
            dest("/etc/app/a.conf"),
            file(named("appsvc", 1001), named("appgrp", 1002)),
        );
        section.paths.insert(
            dest("/etc/app"),
            PathRecord::Directory {
                host: recorded(named("root", 0), named("appsvc", 1001)),
                clamp: None,
            },
        );
        section.paths.insert(
            dest("/opt/orphan"),
            file(
                AccountRef::Unnamed {
                    id: 5000,
                    host_name: None,
                },
                AccountRef::Unnamed {
                    id: 5000,
                    host_name: Some("Bad Name".into()),
                },
            ),
        );
        section.paths.insert(dest("/opt/link"), PathRecord::Symlink);
        section.paths.insert(
            dest("/opt/unread"),
            PathRecord::File {
                host: Ownership::Unknown {
                    reason: "permission denied".into(),
                },
                clamp: None,
            },
        );

        fill(&mut section, &InspectionSnapshot::new(), &exec);

        assert_eq!(names(&section.users), vec!["appsvc", "root"]);
        assert_eq!(names(&section.groups), vec!["appgrp", "appsvc", "root"]);
        assert_eq!(found_user(&section, "root").uid, 0);
        for group in ["appgrp", "appsvc", "root"] {
            assert_found_group(&section, group);
        }
        assert_primary_groups_recorded(&section);
    }

    /// The scan's lifecycle: an owner only the unmanaged walk records
    /// reaches `users`, because the pass runs in `finish_ownership`,
    /// after the walk, not with the cross-inspector passes.
    #[test]
    fn an_unmanaged_owner_lands_in_users_through_the_shared_scan() {
        let exec = host()
            .with_dir("/opt", vec!["app"])
            .with_dir("/opt/app", vec!["run"])
            .with_file("/opt/app/run", "#!/bin/sh\n")
            .with_owner("/opt/app/run", 1001, 1002)
            .with_command(OWNED_SET_QUERY, ok("0 /usr/bin/bash\n"));
        let screened = inspectah_core::machine_state::ScreenedExecutor::new(&exec);
        let source = SourceSystem::PackageBased {
            os_release: OsRelease::default(),
        };
        let accounts = inspectah_collect::accounts::index_host_accounts(&screened);
        let ownership = OwnershipRecorder::new();
        let mut snapshot = collect_shared(
            &source,
            &screened,
            &[],
            &inspectah_core::test_support::test_target(),
            &inspectah_core::test_support::test_base(),
            &NullProgress,
            &AtomicBool::new(false),
            &accounts,
            &ownership,
        )
        .state
        .snapshot;
        snapshot.unmanaged_files =
            Some(inspectah_collect::inspectors::nonrpm::scan_unmanaged_files(
                &screened,
                &ownership,
                &[],
                &[],
                &mut Vec::new(),
            ));

        finish_ownership(&mut snapshot, &screened, &accounts, ownership);

        let section = snapshot.ownership.as_ref().expect("section");
        assert_eq!(found_user(section, "appsvc").uid, 1001);
        assert_found_group(section, "appgrp");
        assert_found_group(section, "appsvc");
    }

    /// A lookup that fails during the pass reaches the scan's
    /// warnings, like the inspectors' lookups do.
    #[test]
    fn the_pass_lookup_failures_reach_scan_warnings() {
        let exec = MockExecutor::new()
            .with_command("getent passwd", ok("root:x:0:0:root:/root:/bin/bash\n"))
            .with_command("getent group", ok("root:x:0:\n"))
            .with_command(
                "getent passwd appsvc",
                ExecResult {
                    stderr: "nss backend offline".into(),
                    exit_code: 1,
                    ..Default::default()
                },
            )
            .with_command_prefix("getent group ", not_found());
        let mut snapshot = InspectionSnapshot::new();
        snapshot.config = Some(ConfigSection {
            files: vec![config_entry("/etc/tmpfiles.d/appsvc.conf", FRAGMENT)],
            withheld: Vec::new(),
        });
        let accounts = inspectah_collect::accounts::index_host_accounts(&exec);

        finish_ownership(&mut snapshot, &exec, &accounts, OwnershipRecorder::new());

        let warned: Vec<_> = snapshot
            .warnings
            .iter()
            .filter(|w| w.inspector == ACCOUNTS_WARNING_SOURCE)
            .map(|w| w.message.as_str())
            .collect();
        assert!(
            warned
                .iter()
                .any(|m| m.contains("`getent passwd appsvc` failed")),
            "{warned:?}"
        );
        let section = snapshot.ownership.as_ref().expect("section");
        assert_eq!(
            section.users.get(&name("appsvc")),
            Some(&UserLookup::NotFound),
            "a failed lookup is a miss, with its warning"
        );
    }

    /// Spec § 4.6: finishing the section runs both detections, once per
    /// carried root, on the scan's executor. A scan whose host lacks
    /// `getfacl` records a gap per root and keeps the capabilities found.
    #[test]
    fn finishing_ownership_detects_acls_and_capabilities() {
        let exec = MockExecutor::new()
            .with_command("getent passwd", ok(""))
            .with_command("getent group", ok(""))
            .with_dir("/etc", vec![])
            .with_dir("/usr/local", vec![])
            .with_command("getcap -r /etc", ok(""))
            .with_command(
                "getcap -r /usr/local",
                ok("/usr/local/bin/probe cap_net_raw=ep\n"),
            );
        let mut snapshot = InspectionSnapshot::new();
        let accounts = inspectah_collect::accounts::index_host_accounts(&exec);

        finish_ownership(&mut snapshot, &exec, &accounts, OwnershipRecorder::new());

        let section = snapshot.ownership.as_ref().expect("section");
        let roots: Vec<_> = section.acl.gaps.iter().map(|g| g.root.as_str()).collect();
        assert_eq!(roots, ["/etc", "/usr/local"]);
        assert!(section.acl.paths.is_empty());
        assert_eq!(
            section.capabilities.paths,
            ["/usr/local/bin/probe".to_string()].into()
        );
        assert!(section.capabilities.gaps.is_empty());
        let detections = exec
            .command_log()
            .into_iter()
            .filter(|c| c.starts_with("getfacl ") || c.starts_with("getcap "))
            .count();
        assert_eq!(detections, 4, "one command per tool and existing root");
    }
}
