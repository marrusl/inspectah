//! What the image does with each scheduled task, one enum per kind of
//! task, tagged `kind`. The refine page shows each through its catalog
//! entry. A link to the row that decides an outcome is not here: the view
//! holds it beside the outcome.

use serde::{Deserialize, Serialize};

use super::scheduled::{CrontabProblem, CrontabRefusal};

/// What the image does with a cron file or a personal crontab. The first
/// variant that holds is the outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CronFileOutcome {
    /// The export does not write the file its Configuration Files row
    /// holds: the row is excluded, or the export withholds it.
    CronFileLeftOut {
        /// A package owns the file, and may put its own version there.
        package_owned: bool,
    },
    /// The scan found the file and holds no text for it.
    CronFileNotCollected,
    /// A personal crontab the export cannot carry.
    CrontabNotCarried { reason: CrontabNotCarriedReason },
    /// A personal crontab that is switched off.
    CrontabSwitchedOff,
    /// Copied, and `cronie` is certainly not in the image.
    CronNotInstalled,
    /// Copied, and the export disables or masks `crond.service`.
    CronServiceNotEnabled,
    /// A cron file, copied.
    CronFileCopied,
    /// `user`'s personal crontab, copied.
    CrontabCopied { user: String },
    /// `user`'s personal crontab, copied, and the scan found no local
    /// account of that name. The user can still come from a directory
    /// service, which the scan does not look up, so this does not say
    /// that the jobs do not run.
    CrontabUserNotLocal { user: String },
}

impl CronFileOutcome {
    /// Whether the file is in the image and cron is known to run it there.
    pub fn cron_runs_it(&self) -> bool {
        matches!(self, Self::CronFileCopied | Self::CrontabCopied { .. })
    }
}

/// Why the export cannot carry a personal crontab: a [`CrontabRefusal`]
/// with the user its sentence names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CrontabNotCarriedReason {
    Unreadable,
    NotAccepted,
    NameRefused { user: String },
    HostsDiffer { user: String },
}

impl CrontabNotCarriedReason {
    /// `refusal` of `user`'s crontab.
    pub fn new(refusal: CrontabRefusal, user: &str) -> Self {
        let user = || user.to_owned();
        match refusal {
            CrontabRefusal::Recorded(CrontabProblem::Unreadable) => Self::Unreadable,
            CrontabRefusal::Recorded(CrontabProblem::NotAccepted) => Self::NotAccepted,
            CrontabRefusal::Recorded(CrontabProblem::HostsDiffer) => {
                Self::HostsDiffer { user: user() }
            }
            CrontabRefusal::NameRefused => Self::NameRefused { user: user() },
        }
    }
}

/// What the image does with a timer from `/etc/systemd/system`. The first
/// variant that holds is the outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalTimerOutcome {
    /// The export does not write the timer's file.
    LocalTimerLeftOut {
        /// The file replaces a package's timer, so its row is in Systemd
        /// units and the package may still provide its own version.
        replaces_packaged: bool,
    },
    /// The timer's row in Systemd units, which would enable it, is
    /// excluded.
    LocalTimerUnitExcluded,
    /// The export declines to enable the timer.
    LocalTimerEnableDeclined,
    /// The timer is not enabled in the image, as on the host.
    LocalTimerNotEnabledOnHost,
    /// The timer is enabled in the image.
    LocalTimerEnabled,
}

/// What the image does with an at job, which is never carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AtJobOutcome {
    /// The Containerfile lists the job's command.
    AtJobNotCarried,
    /// The scan recorded no command, and the Containerfile names the
    /// job's file.
    AtJobCommandNotRecorded,
}
