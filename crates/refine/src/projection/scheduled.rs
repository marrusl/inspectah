//! The Scheduled Tasks rows: what the image does with each cron file and
//! local timer, read from what computes the export.

use std::cell::OnceCell;
use std::collections::BTreeSet;

use inspectah_core::crontab::{CronLine, CrontabFormat, cron_lines};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::CarryAdvisory;
use inspectah_core::types::config::ConfigFileEntry;
use inspectah_core::types::finding::AdvisoryType;
use inspectah_core::types::scheduled::{AtJob, CronJob, Crontab, SystemdTimer};
use inspectah_core::types::task_outcome::{
    AtJobOutcome, CronFileOutcome, CrontabNotCarriedReason, LocalTimerOutcome,
};
use inspectah_core::types::units::{PresetDefault, UnitAction, UnitName};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::classify::cron_file_has_unresolved_hint;
use inspectah_pipeline::render::configtree::{Destination, StagedWrites};
use inspectah_pipeline::render::crontabs::{CrontabFate, crontab_fate};
use inspectah_pipeline::render::not_carried::NotCarriedPackage;
use inspectah_pipeline::render::unit_plan::UnitPlan;
use inspectah_pipeline::render::users::users_created_at_provisioning;

use super::types::{
    CronFileView, CronRowDetail, CrontabSwitchView, LocalTimerView, ProvisionedCronUser,
};
use crate::types::{ItemId, RefinedPackage};

/// The `source` of a timer whose file is in `/etc/systemd/system`.
pub(super) const LOCAL_TIMER: &str = "local";
/// The package that holds cron.
const CRON_PACKAGE: &str = "cronie";
/// The service that runs every cron job.
const CRON_SERVICE: &str = "crond.service";
/// The user every image has.
const ROOT: &str = "root";

/// The Configuration Files entry for the cron file `job`.
fn config_entry<'a>(snap: &'a InspectionSnapshot, job: &CronJob) -> Option<&'a ConfigFileEntry> {
    let path = job.host_path();
    snap.config
        .iter()
        .flat_map(|config| &config.files)
        .find(|entry| entry.path == path)
}

/// The path of `job`'s Configuration Files row: its entry's, or that of a
/// machine-state row, which holds no text.
fn config_path(snap: &InspectionSnapshot, job: &CronJob) -> Option<String> {
    let path = job.host_path();
    let withheld = || {
        snap.config
            .iter()
            .flat_map(|config| &config.withheld)
            .any(|row| row.path == path)
    };
    (config_entry(snap, job).is_some() || withheld()).then_some(path)
}

/// Whether the cron file `job` comes with its package, unedited: the image
/// has it when it has the package, and the export writes no copy.
pub(super) fn comes_with_its_package(snap: &InspectionSnapshot, job: &CronJob) -> bool {
    job.rpm_owned && job.personal_user().is_none() && config_path(snap, job).is_none()
}

/// The jobs in `text`, the text of `job`'s file. A script directory's file
/// is a script, which holds none.
fn jobs_in(job: &CronJob, text: &str) -> Vec<CronLine> {
    if job.period().is_some() {
        return Vec::new();
    }
    let format = match job.personal_user() {
        Some(_) => CrontabFormat::Personal,
        None => CrontabFormat::System,
    };
    cron_lines(text, format).collect()
}

/// What the row of `job` shows of its file, from the text the snapshot
/// holds.
pub(super) fn cron_row_detail(snap: &InspectionSnapshot, job: &CronJob) -> CronRowDetail {
    let text = match &job.crontab {
        Some(Crontab::Text(text)) => Some(text.as_str()),
        Some(_) => None,
        None => config_entry(snap, job).map(|entry| entry.content.as_str()),
    };
    CronRowDetail {
        jobs: text.map(|text| jobs_in(job, text)).unwrap_or_default(),
        period: job.period(),
        config_path: config_path(snap, job),
    }
}

/// What the image does with an at job. The Containerfile's FIXME tells the
/// two apart the same way.
pub(super) fn at_job_outcome(job: &AtJob) -> AtJobOutcome {
    if job.command.trim().is_empty() {
        AtJobOutcome::AtJobCommandNotRecorded
    } else {
        AtJobOutcome::AtJobNotCarried
    }
}

/// A timer row's id: `timer:<path>` for a timer read from its own file, or
/// `timer:<name>` when the snapshot records no path. An instance timer
/// described from its template's file records that file as its `path`,
/// which the template's own row and every other instance share, so it is
/// `timer-instance:` and the JSON-encoded `[path, name]`, which no two
/// descriptions share and no separator could make ambiguous.
pub fn timer_row_id(path: &str, name: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    let own_file = file == name || file.strip_suffix(".timer") == Some(name);
    if path.is_empty() {
        format!("timer:{name}")
    } else if own_file {
        format!("timer:{path}")
    } else {
        format!("timer-instance:{}", serde_json::json!([path, name]))
    }
}

/// The export as it stands, for the outcomes of the scheduled rows.
pub(super) struct TaskExport<'a> {
    snap: &'a InspectionSnapshot,
    staged: &'a StagedWrites<'a>,
    plan: &'a UnitPlan,
    uploads: &'a VerifiedUploads,
    /// [`users_created_at_provisioning`], worked out for the first job
    /// that names a user other than root.
    provisioned: OnceCell<BTreeSet<String>>,
}

impl<'a> TaskExport<'a> {
    pub(super) fn new(
        snap: &'a InspectionSnapshot,
        staged: &'a StagedWrites<'a>,
        plan: &'a UnitPlan,
        uploads: &'a VerifiedUploads,
    ) -> Self {
        Self {
            snap,
            staged,
            plan,
            uploads,
            provisioned: OnceCell::new(),
        }
    }

    /// One view per cron file and personal crontab. `packages` and
    /// `not_carried` are the rows Packages shows.
    pub(super) fn cron_files(
        &self,
        packages: &[RefinedPackage],
        not_carried: &[NotCarriedPackage],
    ) -> Vec<CronFileView> {
        let cronie_row = || {
            packages
                .iter()
                .map(|row| (&row.entry.name, &row.entry.arch))
                .chain(not_carried.iter().map(|row| (&row.name, &row.arch)))
                .find(|(name, _)| *name == CRON_PACKAGE)
                .map(|(name, arch)| ItemId::Package {
                    name: name.clone(),
                    arch: arch.clone(),
                })
        };
        self.snap
            .scheduled_tasks
            .iter()
            .flat_map(|scheduled| &scheduled.cron_jobs)
            .map(|job| {
                let outcome = self.cron_file_outcome(job);
                CronFileView {
                    path: job.path.clone(),
                    host_path: job.host_path(),
                    switch: job.has_switch().then(|| CrontabSwitchView {
                        disposition: job.disposition.clone(),
                        advisories: cron_file_has_unresolved_hint(self.snap, job)
                            .then_some(CarryAdvisory::UnresolvedRedactionHint)
                            .into_iter()
                            .collect(),
                    }),
                    runner_row: match &outcome {
                        Some(CronFileOutcome::CronNotInstalled) => cronie_row(),
                        Some(CronFileOutcome::CronServiceNotEnabled) => self
                            .unit_change(CRON_SERVICE)
                            .map(|unit| ItemId::Unit { unit }),
                        _ => None,
                    },
                    provisioned_users: match &outcome {
                        Some(outcome) if outcome.cron_runs_it() => self.provisioned_users(job),
                        _ => Vec::new(),
                    },
                    outcome,
                }
            })
            .collect()
    }

    /// The first of [`CronFileOutcome`]'s variants that holds for `job`.
    fn cron_file_outcome(&self, job: &CronJob) -> Option<CronFileOutcome> {
        let copied = match (crontab_fate(job), job.personal_user()) {
            (Some(CrontabFate::Refused(refusal)), Some(user)) => {
                return Some(CronFileOutcome::CrontabNotCarried {
                    reason: CrontabNotCarriedReason::new(refusal, user),
                });
            }
            (Some(CrontabFate::Off), _) => return Some(CronFileOutcome::CrontabSwitchedOff),
            (Some(CrontabFate::Carried(crontab)), _) => CronFileOutcome::CrontabCopied {
                user: crontab.user.as_str().to_owned(),
            },
            _ if comes_with_its_package(self.snap, job) => return None,
            _ if !self.collected(job) => return Some(CronFileOutcome::CronFileNotCollected),
            _ if self.staged_text(&job.path).is_none() => {
                return Some(CronFileOutcome::CronFileLeftOut {
                    package_owned: job.rpm_owned,
                });
            }
            _ => CronFileOutcome::CronFileCopied,
        };
        Some(if self.plan.package_is_absent(CRON_PACKAGE) {
            CronFileOutcome::CronNotInstalled
        } else if self.plans(CRON_SERVICE, &[UnitAction::Disable, UnitAction::Mask]) {
            CronFileOutcome::CronServiceNotEnabled
        } else {
            copied
        })
    }

    /// Whether the scan has a Configuration Files row for `job` that does
    /// not record a failed read.
    fn collected(&self, job: &CronJob) -> bool {
        let unread = |entry: &ConfigFileEntry| {
            entry
                .disposition
                .advisory()
                .is_some_and(|a| a.advisory_type == AdvisoryType::ContentNotCaptured)
        };
        config_path(self.snap, job).is_some() && !config_entry(self.snap, job).is_some_and(unread)
    }

    /// The text the export writes at `path`, if it writes a file there.
    fn staged_text(&self, path: &str) -> Option<&str> {
        let dest = Destination::new(path).ok()?;
        Some(&self.staged.writes.get(&dest)?.content)
    }

    /// Whether the export runs one of `actions` on `unit`.
    fn plans(&self, unit: &str, actions: &[UnitAction]) -> bool {
        self.plan
            .planned
            .iter()
            .any(|planned| planned.name().as_str() == unit && actions.contains(&planned.action()))
    }

    /// `unit`, when Systemd units has a state row for it.
    fn unit_change(&self, unit: &str) -> Option<UnitName> {
        self.snap
            .units
            .iter()
            .flat_map(|units| &units.state_changes)
            .map(|change| change.unit().name())
            .find(|name| name.as_str() == unit)
            .cloned()
    }

    /// The users the jobs in `job`'s file run as who are created at
    /// provisioning, by first appearance.
    fn provisioned_users(&self, job: &CronJob) -> Vec<ProvisionedCronUser> {
        let text = match crontab_fate(job) {
            Some(CrontabFate::Carried(crontab)) => crontab.text,
            _ => self.staged_text(&job.path).unwrap_or_default(),
        };
        let mut users: Vec<ProvisionedCronUser> = Vec::new();
        for line in jobs_in(job, text) {
            let Some(name) = line.user.as_deref().or(job.personal_user()) else {
                continue;
            };
            if let Some(user) = users.iter_mut().find(|user| user.name == name) {
                user.has_reboot_job |= line.runs_at_boot();
            } else if name != ROOT && self.created_at_provisioning().contains(name) {
                users.push(ProvisionedCronUser {
                    name: name.to_owned(),
                    has_reboot_job: line.runs_at_boot(),
                });
            }
        }
        users
    }

    fn created_at_provisioning(&self) -> &BTreeSet<String> {
        self.provisioned
            .get_or_init(|| users_created_at_provisioning(self.snap, self.uploads))
    }

    /// One view per timer from `/etc/systemd/system`.
    pub(super) fn local_timers(&self) -> Vec<LocalTimerView> {
        self.snap
            .scheduled_tasks
            .iter()
            .flat_map(|scheduled| &scheduled.systemd_timers)
            .filter(|timer| timer.source == LOCAL_TIMER)
            .map(|timer| {
                let shadow = self.shadow_row(timer);
                LocalTimerView {
                    id: timer_row_id(&timer.path, &timer.name),
                    outcome: self.local_timer_outcome(timer, shadow.is_some()),
                    file_row: shadow.or_else(|| self.timer_config_row(timer)),
                }
            })
            .collect()
    }

    /// The drop-in row of a timer file that replaces a package's timer.
    fn shadow_row(&self, timer: &SystemdTimer) -> Option<ItemId> {
        self.snap
            .units
            .iter()
            .flat_map(|units| &units.drop_ins)
            .find(|row| same_file(&row.path, &timer.path))
            .map(|row| ItemId::DropIn {
                path: row.path.clone(),
            })
    }

    fn timer_config_row(&self, timer: &SystemdTimer) -> Option<ItemId> {
        self.snap
            .config
            .iter()
            .flat_map(|config| &config.files)
            .find(|entry| same_file(&entry.path, &timer.path))
            .map(|entry| ItemId::Config {
                path: entry.path.clone(),
            })
    }

    /// The first of [`LocalTimerOutcome`]'s variants that holds for
    /// `timer`.
    fn local_timer_outcome(
        &self,
        timer: &SystemdTimer,
        replaces_packaged: bool,
    ) -> LocalTimerOutcome {
        if self.staged_text(&timer.path).is_none() {
            return LocalTimerOutcome::LocalTimerLeftOut { replaces_packaged };
        }
        let unit = format!("{}.timer", timer.name);
        let units = self.snap.units.as_ref();
        let unit_row_excluded = units.is_some_and(|units| {
            units.state_changes.iter().any(|change| {
                change.unit().name().as_str() == unit && !change.disposition.is_included()
            })
        });
        if unit_row_excluded {
            return LocalTimerOutcome::LocalTimerUnitExcluded;
        }
        let declined = self
            .plan
            .declined
            .iter()
            .any(|(name, action, _)| name.as_str() == unit && *action == UnitAction::Enable);
        if declined {
            return LocalTimerOutcome::LocalTimerEnableDeclined;
        }
        // A file that replaces a package's timer keeps what the package's
        // preset gave the timer, so the export writes a command only for a
        // host that differs from the preset.
        let enabled_by_preset = replaces_packaged
            && !self.plans(&unit, &[UnitAction::Disable, UnitAction::Mask])
            && units.is_some_and(|units| {
                units.inventory.iter().any(|entry| {
                    entry.unit.as_str() == unit && entry.preset == Some(PresetDefault::Enable)
                })
            });
        if enabled_by_preset || self.plans(&unit, &[UnitAction::Enable]) {
            LocalTimerOutcome::LocalTimerEnabled
        } else {
            LocalTimerOutcome::LocalTimerNotEnabledOnHost
        }
    }
}

/// Whether two recorded paths name one file: a timer's path has no leading
/// `/`, and a row's has one.
fn same_file(a: &str, b: &str) -> bool {
    a.trim_start_matches('/') == b.trim_start_matches('/')
}
