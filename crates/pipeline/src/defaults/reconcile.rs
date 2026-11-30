//! Reconciliation: a disposition that follows from another row's.

use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;

/// A generated timer is carried only with the cron job it was generated
/// from (spec § 4.5). Every decided generated timer whose cron job is not
/// included is excluded with `cron_job_excluded`, naming the cron job,
/// whatever its own row said, so the two rows never disagree in an export.
///
/// The row's `edited` is kept: this follows from the cron job's row and is
/// not a decision about the timer's. Run by `finish_scan` after the
/// defaults, and by refine's projection after the operator's edits.
pub fn exclude_timers_of_excluded_cron_jobs(snapshot: &mut InspectionSnapshot) {
    let Some(sched) = snapshot.scheduled_tasks.as_mut() else {
        return;
    };
    let excluded: Vec<&str> = sched
        .cron_jobs
        .iter()
        .filter(|c| !c.disposition.is_included())
        .map(|c| c.path.as_str())
        .collect();
    for unit in &mut sched.generated_timer_units {
        let Disposition::Decided { edited, .. } = unit.disposition else {
            continue;
        };
        if let Some(cron_job) = excluded.iter().find(|path| unit.generated_from(path)) {
            unit.disposition = Disposition::Decided {
                include: false,
                reason: Some(DefaultReason::CronJobExcluded {
                    cron_job: (*cron_job).to_string(),
                }),
                edited,
            };
        }
    }
}
