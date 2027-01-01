//! Personal crontabs, the files in `/var/spool/cron`: the text goes into
//! the image under `/usr`, and a `tmpfiles.d` line copies it to the spool
//! at boot on a machine that has no crontab for the user.
//!
//! Cron refuses a crontab whose owner is neither root nor its user, and
//! the scan's uid need not be the machine's, so every line says `root`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use inspectah_core::defaults::reasons::DefaultReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::finding::Disposition;
use inspectah_core::types::scheduled::{CarriableCrontab, CronJob, CrontabProblem, CrontabRefusal};
use inspectah_core::types::task_outcome::CronFileOutcome;

use super::advisory::catalog_label;
use super::language_packages::sanitize_for_comment;

/// Where the image holds the crontabs, each named for its user.
const IMAGE_DIR: &str = "/usr/share/inspectah/crontabs";
/// The `tmpfiles.d` file that copies each to the spool.
const TMPFILES_CONF: &str = "/usr/lib/tmpfiles.d/inspectah-crontabs.conf";
/// Where cron reads personal crontabs.
const SPOOL_DIR: &str = "/var/spool/cron";
/// The mode cronie gives the spool directory. A `C` line makes a missing
/// parent `0755`, and not every cronie has a `tmpfiles.d` file that sets it.
const SPOOL_DIR_MODE: u32 = 0o700;
/// The mode of a crontab, staged and on the machine. At `0644` every user
/// of the machine could read the image's copy, passwords included.
const CRONTAB_MODE: u32 = 0o600;

/// What the export does with one personal crontab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrontabFate<'a> {
    /// The image gets it.
    Carried(CarriableCrontab<'a>),
    /// The export cannot carry it, whether or not it is switched on.
    Refused(CrontabRefusal),
    /// It is switched off.
    Off,
}

/// What the export does with the personal crontab of `job`; `None` for any
/// other cron file. Refine's row and the export both read this.
pub fn crontab_fate(job: &CronJob) -> Option<CrontabFate<'_>> {
    Some(match job.personal_crontab()? {
        Err(refusal) => CrontabFate::Refused(refusal),
        Ok(crontab) if job.disposition.is_included() => CrontabFate::Carried(crontab),
        Ok(_) => CrontabFate::Off,
    })
}

/// What refine's row and the reports say of a crontab the image gets.
pub fn copied_crontab_outcome(
    snap: &InspectionSnapshot,
    crontab: &CarriableCrontab<'_>,
) -> CronFileOutcome {
    let user = crontab.user.as_str().to_owned();
    if lacks_local_account(snap, &user) {
        CronFileOutcome::CrontabUserNotLocal { user }
    } else {
        CronFileOutcome::CrontabCopied { user }
    }
}

/// What a report says of the cron file `job` beyond its decision:
/// [`CronFileOutcome::CrontabUserNotLocal`], when that is what holds.
pub(super) fn missing_account_note(
    snap: &InspectionSnapshot,
    job: &CronJob,
) -> Option<CronFileOutcome> {
    let Some(CrontabFate::Carried(crontab)) = crontab_fate(job) else {
        return None;
    };
    Some(copied_crontab_outcome(snap, &crontab))
        .filter(|outcome| matches!(outcome, CronFileOutcome::CrontabUserNotLocal { .. }))
}

/// Whether the host's `/etc/passwd`, as the scan recorded it, has no
/// account named `user`. False when the snapshot cannot tell: a scan
/// whose accounts were not read has no section, and a fleet records no
/// system account. Every host's own record has root, so a record without
/// uid 0 is not complete.
fn lacks_local_account(snap: &InspectionSnapshot, user: &str) -> bool {
    const ROOT_UID: u32 = 0;
    let Some(accounts) = &snap.users_groups else {
        return false;
    };
    let system = &accounts.system_users;
    system.iter().any(|account| account.uid == ROOT_UID)
        && !system.iter().any(|account| account.name.as_str() == user)
        && !accounts
            .users
            .iter()
            .any(|account| account.get("name").and_then(|name| name.as_str()) == Some(user))
}

/// What the export does with each personal crontab, by user name: the
/// Containerfile lines, the staged files and the secrets review all read
/// this, so none of them names a crontab another leaves out.
pub(super) struct CrontabPlan<'a> {
    /// The text of each crontab the image gets.
    carried: BTreeMap<String, &'a str>,
    /// The users of `carried` with no local account on the host.
    no_account: BTreeSet<String>,
    /// The default that leaves out each one the image could get, as when
    /// not every host of a fleet has it.
    left_out: BTreeMap<&'a str, &'a DefaultReason>,
    /// Why each one that cannot be carried is left out. One the operator
    /// switched off is in none of the three.
    refused: BTreeMap<&'a str, CrontabRefusal>,
}

impl<'a> CrontabPlan<'a> {
    pub(super) fn of(snap: &'a InspectionSnapshot) -> Self {
        let mut plan = Self {
            carried: BTreeMap::new(),
            no_account: BTreeSet::new(),
            left_out: BTreeMap::new(),
            refused: BTreeMap::new(),
        };
        for job in snap.scheduled_tasks.iter().flat_map(|s| &s.cron_jobs) {
            let (Some(user), Some(fate)) = (job.personal_user(), crontab_fate(job)) else {
                continue;
            };
            match fate {
                CrontabFate::Carried(crontab) => {
                    if lacks_local_account(snap, user) {
                        plan.no_account.insert(user.to_owned());
                    }
                    plan.carried
                        .insert(crontab.user.as_str().to_owned(), crontab.text);
                }
                CrontabFate::Refused(refusal) if !switched_off(&job.disposition) => {
                    plan.refused.insert(user, refusal);
                }
                CrontabFate::Off => {
                    if let Disposition::Decided {
                        reason: Some(reason),
                        edited: false,
                        ..
                    } = &job.disposition
                    {
                        plan.left_out.insert(user, reason);
                    }
                }
                CrontabFate::Refused(_) => {}
            }
        }
        plan
    }

    /// The host path of each crontab the image gets.
    pub(super) fn carried_host_paths(&self) -> impl Iterator<Item = String> + '_ {
        self.carried.keys().map(|user| spool_path(user))
    }

    /// The Scheduled Tasks section's lines for personal crontabs.
    pub(super) fn containerfile_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if !self.carried.is_empty() {
            let users: Vec<&str> = self.carried.keys().map(String::as_str).collect();
            lines.push(format!(
                "# Personal crontabs, copied to {SPOOL_DIR} at boot: {}",
                users.join(", ")
            ));
            if !self.no_account.is_empty() {
                let users: Vec<&str> = self.no_account.iter().map(String::as_str).collect();
                lines.push(format!(
                    "# No local account on the host: {}. Cron runs a user's jobs only where the",
                    users.join(", ")
                ));
                lines.push("# user exists, for example from a directory service.".into());
            }
            lines.push(format!("COPY config{IMAGE_DIR}/ {IMAGE_DIR}/"));
            let (dir, _) = TMPFILES_CONF
                .rsplit_once('/')
                .expect("TMPFILES_CONF is an absolute file path");
            lines.push(format!("COPY config{TMPFILES_CONF} {dir}/"));
        }
        if !self.left_out.is_empty() {
            let names: Vec<String> = self
                .left_out
                .iter()
                .map(|(user, reason)| {
                    let reason = catalog_label(reason).to_lowercase();
                    format!("{} ({reason})", sanitize_for_comment(user))
                })
                .collect();
            lines.push(format!(
                "# Personal crontabs not carried ({}): {}",
                names.len(),
                names.join(", ")
            ));
        }
        for (user, refusal) in &self.refused {
            lines.push(format!(
                "# FIXME: the crontab of {} is not carried: {}",
                sanitize_for_comment(user),
                refusal_text(*refusal)
            ));
        }
        lines
    }
}

/// Whether an operator, and no default, left the row out.
fn switched_off(disposition: &Disposition) -> bool {
    matches!(
        disposition,
        Disposition::Decided {
            include: false,
            edited: true,
            ..
        }
    )
}

/// `user`'s crontab on a machine.
fn spool_path(user: &str) -> String {
    format!("{SPOOL_DIR}/{user}")
}

/// The user whose crontab is at the host path `path`, if one's is.
pub(super) fn crontab_user(path: &str) -> Option<&str> {
    path.strip_prefix(SPOOL_DIR)?.strip_prefix('/')
}

fn refusal_text(refusal: CrontabRefusal) -> &'static str {
    match refusal {
        CrontabRefusal::Recorded(CrontabProblem::Unreadable) => "the scan could not read it",
        CrontabRefusal::Recorded(CrontabProblem::NotAccepted) => {
            "it is not a regular file, or cron refuses its owner or permissions"
        }
        CrontabRefusal::Recorded(CrontabProblem::HostsDiffer) => {
            "the hosts have different crontabs for this user"
        }
        CrontabRefusal::NameRefused => {
            "inspectah does not write this user name into a build file. Add this crontab to the \
             image yourself"
        }
    }
}

/// Stage each carried crontab, mode `0600`, and the `tmpfiles.d` file that
/// copies them, under `out` for the Scheduled Tasks section's `COPY`
/// lines. Nothing is written when no crontab is carried.
pub fn write_crontabs(snap: &InspectionSnapshot, out: &Path) -> std::io::Result<()> {
    let plan = CrontabPlan::of(snap);
    if plan.carried.is_empty() {
        return Ok(());
    }
    let staged = |image_path: &str| out.join(format!("config{image_path}"));
    std::fs::create_dir_all(staged(IMAGE_DIR))?;
    // First, so the directory has its mode before anything is copied in.
    let mut conf = format!("d {SPOOL_DIR} {SPOOL_DIR_MODE:04o} root root -\n");
    for (user, text) in &plan.carried {
        let image_path = format!("{IMAGE_DIR}/{user}");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(CRONTAB_MODE)
            .open(staged(&image_path))?;
        // Created with the mode, so the text is never readable by others,
        // and set to it, because the umask can narrow a create mode.
        file.set_permissions(std::fs::Permissions::from_mode(CRONTAB_MODE))?;
        file.write_all(text.as_bytes())?;
        conf.push_str(&format!(
            "C {} {CRONTAB_MODE:04o} root root - {image_path}\n",
            spool_path(user)
        ));
    }
    let conf_path = staged(TMPFILES_CONF);
    if let Some(dir) = conf_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(conf_path, conf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::scheduled::{Crontab, ScheduledTaskSection};

    fn host(jobs: Vec<CronJob>) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.scheduled_tasks = Some(ScheduledTaskSection {
            cron_jobs: jobs,
            ..Default::default()
        });
        snap
    }

    fn text(user: &str) -> CronJob {
        CronJob::personal(user, Crontab::Text(format!("@daily /opt/{user}")))
    }

    fn not_carried(user: &str, problem: CrontabProblem) -> CronJob {
        CronJob::personal(user, Crontab::NotCarried(problem))
    }

    fn excluded(mut job: CronJob, edited: bool) -> CronJob {
        job.disposition = Disposition::Decided {
            include: false,
            reason: None,
            edited,
        };
        job
    }

    #[test]
    fn carried_crontabs_get_one_comment_and_two_copies() {
        let snap = host(vec![
            text("bob"),
            text("alice"),
            excluded(text("carol"), true),
        ]);
        assert_eq!(
            CrontabPlan::of(&snap).containerfile_lines(),
            [
                "# Personal crontabs, copied to /var/spool/cron at boot: alice, bob",
                "COPY config/usr/share/inspectah/crontabs/ /usr/share/inspectah/crontabs/",
                "COPY config/usr/lib/tmpfiles.d/inspectah-crontabs.conf /usr/lib/tmpfiles.d/",
            ]
        );
        let dir = tempfile::tempdir().unwrap();
        write_crontabs(&snap, dir.path()).unwrap();
        let conf = dir
            .path()
            .join("config/usr/lib/tmpfiles.d/inspectah-crontabs.conf");
        assert_eq!(
            std::fs::read_to_string(conf).unwrap(),
            "d /var/spool/cron 0700 root root -\n\
             C /var/spool/cron/alice 0600 root root - /usr/share/inspectah/crontabs/alice\n\
             C /var/spool/cron/bob 0600 root root - /usr/share/inspectah/crontabs/bob\n"
        );
        let crontabs = dir.path().join("config/usr/share/inspectah/crontabs");
        let mut names: Vec<String> = std::fs::read_dir(&crontabs)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["alice", "bob"]);
        let alice = crontabs.join("alice");
        assert_eq!(std::fs::read(&alice).unwrap(), b"@daily /opt/alice");
        let mode = std::fs::metadata(&alice).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
    }

    #[test]
    fn no_carried_crontab_means_no_line_and_no_file() {
        for jobs in [vec![], vec![excluded(text("alice"), true)]] {
            let snap = host(jobs);
            assert!(CrontabPlan::of(&snap).containerfile_lines().is_empty());
            let dir = tempfile::tempdir().unwrap();
            write_crontabs(&snap, dir.path()).unwrap();
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    /// Each reason has its line, by user name; an operator's own switch
    /// has none, and a fleet's default does not silence a reason.
    #[test]
    fn a_crontab_that_cannot_be_carried_says_why() {
        let snap = host(vec![
            not_carried("dave", CrontabProblem::HostsDiffer),
            not_carried("carol", CrontabProblem::NotAccepted),
            text("it's\n@example.com"),
            excluded(not_carried("bob", CrontabProblem::Unreadable), false),
            excluded(not_carried("erin", CrontabProblem::Unreadable), true),
            excluded(text("x@example.com"), true),
        ]);
        assert_eq!(
            CrontabPlan::of(&snap).containerfile_lines(),
            [
                "# FIXME: the crontab of bob is not carried: the scan could not read it",
                "# FIXME: the crontab of carol is not carried: it is not a regular file, or cron \
                 refuses its owner or permissions",
                "# FIXME: the crontab of dave is not carried: the hosts have different crontabs \
                 for this user",
                "# FIXME: the crontab of it''s\\n@example.com is not carried: inspectah does not \
                 write this user name into a build file. Add this crontab to the image yourself",
            ]
        );
        let dir = tempfile::tempdir().unwrap();
        write_crontabs(&snap, dir.path()).unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
