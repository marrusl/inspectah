use super::account_name::AccountName;
use super::aggregate::AggregatePrevalence;
use super::finding::Disposition;
use super::units::UnitName;
use serde::{Deserialize, Serialize};

/// The directory cron reads personal crontabs from, each file named for
/// its user, as a row's `path` records it: without the leading `/`.
const CRONTAB_SPOOL: &str = "var/spool/cron/";

/// What the scan holds of a personal crontab: its text, or why the export
/// does not carry it, never both.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Crontab {
    /// The file's text byte for byte, a missing last newline included.
    /// Redaction replaces the credentials in it.
    Text(String),
    /// Why there is no text.
    NotCarried(CrontabProblem),
}

/// Why a row holds no text for a personal crontab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrontabProblem {
    /// The read failed, the file is over 1 MB, or it is not UTF-8.
    Unreadable,
    /// Not a regular file, or cron refuses its owner or permissions.
    NotAccepted,
    /// A fleet's hosts have different crontabs for the user.
    HostsDiffer,
}

/// Why the export leaves out a personal crontab that is switched on: what
/// the row records, or the user's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrontabRefusal {
    Recorded(CrontabProblem),
    /// [`AccountName`] refuses the name. Worked out from the path each
    /// time and never stored, so the row and the render cannot disagree.
    NameRefused,
}

/// A personal crontab the export can carry: a proved user name, which is
/// also the staged file's name, and the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarriableCrontab<'a> {
    pub user: AccountName,
    pub text: &'a str,
}

/// How often cron runs the scripts of an `/etc/cron.<period>` directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CronPeriod {
    Hourly,
    Daily,
    Weekly,
    Monthly,
}

/// How a cron row breaks what a snapshot holds about personal crontabs
/// ([`CronJob::check_crontab`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CrontabRule {
    #[error("the row holds a personal crontab, and the path is not one")]
    NotPersonal,
    #[error("the row of a personal crontab holds neither its text nor why there is none")]
    Unrecorded,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CronJob {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub rpm_owned: bool,
    /// Set on the row of a personal crontab, by [`CronJob::personal`], and
    /// on no other: a cron file under `/etc` is a configuration entry,
    /// which holds its text. A snapshot that breaks this does not load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crontab: Option<Crontab>,
    #[serde(default)]
    pub disposition: Disposition,
    pub aggregate: Option<AggregatePrevalence>,
}

impl CronJob {
    /// The row of `user`'s personal crontab, switched on.
    pub fn personal(user: &str, crontab: Crontab) -> Self {
        Self {
            path: format!("{CRONTAB_SPOOL}{user}"),
            source: format!("spool/cron ({user})"),
            crontab: Some(crontab),
            disposition: Disposition::included(),
            ..Default::default()
        }
    }

    /// The user whose personal crontab this row is, or `None` for any
    /// other cron file.
    pub fn personal_user(&self) -> Option<&str> {
        self.path
            .trim_start_matches('/')
            .strip_prefix(CRONTAB_SPOOL)
            .filter(|user| !user.is_empty() && !user.contains('/'))
    }

    /// The period of a script in `/etc/cron.hourly` and the like, or
    /// `None` for a crontab, which holds its schedules itself.
    pub fn period(&self) -> Option<CronPeriod> {
        let (dir, _) = self.path.trim_start_matches('/').rsplit_once('/')?;
        match dir {
            "etc/cron.hourly" => Some(CronPeriod::Hourly),
            "etc/cron.daily" => Some(CronPeriod::Daily),
            "etc/cron.weekly" => Some(CronPeriod::Weekly),
            "etc/cron.monthly" => Some(CronPeriod::Monthly),
            _ => None,
        }
    }

    /// The file's path on the host, with its leading `/`.
    pub fn host_path(&self) -> String {
        format!("/{}", self.path.trim_start_matches('/'))
    }

    /// The personal crontab the export can carry, or why it cannot. `None`
    /// for any other cron file. Whether the row is switched on is not read.
    pub fn personal_crontab(&self) -> Option<Result<CarriableCrontab<'_>, CrontabRefusal>> {
        let user = self.personal_user()?;
        Some(match self.crontab.as_ref()? {
            Crontab::NotCarried(problem) => Err(CrontabRefusal::Recorded(*problem)),
            Crontab::Text(text) => AccountName::parse(user)
                .map(|user| CarriableCrontab { user, text })
                .map_err(|_| CrontabRefusal::NameRefused),
        })
    }

    /// Whether the row offers a switch: a decision on a personal crontab
    /// the export can carry. A cron file under `/etc` is decided on its
    /// configuration row, and a crontab the export cannot carry stays out
    /// either way.
    pub fn has_switch(&self) -> bool {
        self.disposition.is_decided() && matches!(self.personal_crontab(), Some(Ok(_)))
    }

    /// Whether the row holds a crontab exactly when it is a personal one.
    pub fn check_crontab(&self) -> Result<(), CrontabRule> {
        match (self.personal_user(), &self.crontab) {
            (None, Some(_)) => Err(CrontabRule::NotPersonal),
            (Some(_), None) => Err(CrontabRule::Unrecorded),
            _ => Ok(()),
        }
    }
}

/// A systemd timer found on the host, as a description: when it fires and
/// what it runs. It controls nothing. A local timer's file is a config
/// entry with its own row, and the timer's state is a unit row in the
/// units section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SystemdTimer {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub on_calendar: String,
    #[serde(default)]
    pub exec_start: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub path: String,
    /// The unit the timer starts, as the inspector resolved it from this
    /// file and its drop-ins (§ 8).
    #[serde(default)]
    pub trigger: TimerTrigger,
    /// The drop-ins under `/etc/systemd/system` whose leaving out can
    /// change `trigger` (§ 8): the one that holds the accepted `Unit=`, and
    /// any at or before it that hides a drop-in of its file name. A drop-in
    /// after the accepted value, or one whose `Unit=` lines are all
    /// ignored, is not listed unless it hides another. For an `Unresolved`
    /// trigger, every `/etc` drop-in up to and including the one holding
    /// that value. The timer's own file is never listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trigger_drop_ins: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<AggregatePrevalence>,
}

/// The unit a timer starts (§ 8): its `Unit=`, or the same-named
/// `.service` when it sets none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerTrigger {
    /// The unit the timer starts.
    Unit(UnitName),
    /// `Unit=` holds a value the inspector cannot make into a unit name.
    /// Also what a description that records no trigger reads as, so a
    /// snapshot that lacks the field is never read as having no trigger to
    /// check.
    #[default]
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AtJob {
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub working_dir: String,
    #[serde(default)]
    pub disposition: Disposition,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<AggregatePrevalence>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScheduledTaskSection {
    #[serde(default)]
    pub cron_jobs: Vec<CronJob>,
    #[serde(default)]
    pub systemd_timers: Vec<SystemdTimer>,
    #[serde(default)]
    pub at_jobs: Vec<AtJob>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Disposition;

    #[test]
    fn test_scheduled_section_roundtrip() {
        let section = ScheduledTaskSection {
            cron_jobs: vec![CronJob {
                path: "/etc/cron.d/backup".into(),
                source: "file".into(),
                disposition: Disposition::included(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let json = serde_json::to_string(&section).unwrap();
        let parsed: ScheduledTaskSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, parsed);
    }

    #[test]
    fn cron_job_without_include_deserializes_as_true() {
        let json = r#"{"path":"/etc/cron.d/backup","source":"file"}"#;
        let cj: CronJob = serde_json::from_str(json).unwrap();
        assert!(
            cj.disposition.is_included(),
            "missing include field should deserialize as true"
        );
    }

    /// The wire form holds the text or one reason, and an `/etc` row
    /// neither.
    #[test]
    fn a_personal_crontab_is_its_text_or_a_reason_on_the_wire() {
        let cases = [
            (
                Crontab::Text("@daily x".into()),
                serde_json::json!({"text": "@daily x"}),
            ),
            (
                Crontab::NotCarried(CrontabProblem::Unreadable),
                serde_json::json!({"not_carried": "unreadable"}),
            ),
            (
                Crontab::NotCarried(CrontabProblem::NotAccepted),
                serde_json::json!({"not_carried": "not_accepted"}),
            ),
            (
                Crontab::NotCarried(CrontabProblem::HostsDiffer),
                serde_json::json!({"not_carried": "hosts_differ"}),
            ),
        ];
        for (crontab, wire) in cases {
            let job = CronJob::personal("alice", crontab);
            let json = serde_json::to_value(&job).unwrap();
            assert_eq!(json["crontab"], wire);
            assert_eq!(serde_json::from_value::<CronJob>(json).unwrap(), job);
        }
        let both = serde_json::json!({"text": "x", "not_carried": "unreadable"});
        assert!(serde_json::from_value::<Crontab>(both).is_err());
        let etc = serde_json::to_value(CronJob {
            path: "etc/crontab".into(),
            ..Default::default()
        })
        .unwrap();
        assert!(etc.get("crontab").is_none(), "{etc}");
    }

    #[test]
    fn only_a_file_in_the_spool_is_a_personal_crontab() {
        let user_of = |path: &str| {
            CronJob {
                path: path.into(),
                ..Default::default()
            }
            .personal_user()
            .map(str::to_owned)
        };
        assert_eq!(user_of("var/spool/cron/alice").as_deref(), Some("alice"));
        assert_eq!(user_of("/var/spool/cron/alice").as_deref(), Some("alice"));
        for other in [
            "etc/crontab",
            "etc/cron.d/alice",
            "var/spool/cron/",
            "var/spool/cron/a/b",
            "var/spool/cronie/alice",
        ] {
            assert_eq!(user_of(other), None, "{other}");
        }
    }

    #[test]
    fn only_a_script_directory_has_a_period() {
        let cases = [
            ("etc/cron.hourly/0anacron", Some(CronPeriod::Hourly)),
            ("/etc/cron.daily/cleanup.sh", Some(CronPeriod::Daily)),
            ("etc/cron.weekly/x", Some(CronPeriod::Weekly)),
            ("etc/cron.monthly/x", Some(CronPeriod::Monthly)),
            ("etc/cron.d/daily", None),
            ("etc/crontab", None),
            ("var/spool/cron/alice", None),
        ];
        for (path, expected) in cases {
            let job = CronJob {
                path: path.into(),
                ..Default::default()
            };
            assert_eq!(job.period(), expected, "{path}");
        }
    }

    #[test]
    fn a_name_no_account_can_have_is_refused_at_render_time() {
        let text = || Crontab::Text("@daily x\n".into());
        let alice = CronJob::personal("alice", text());
        let carried = alice.personal_crontab().unwrap().unwrap();
        assert_eq!(
            (carried.user.as_str(), carried.text),
            ("alice", "@daily x\n")
        );
        for name in ["alice@example.com", "a b", "-x", "1000", "..", "x$"] {
            assert_eq!(
                CronJob::personal(name, text()).personal_crontab(),
                Some(Err(CrontabRefusal::NameRefused)),
                "{name}"
            );
        }
        let unread = Crontab::NotCarried(CrontabProblem::Unreadable);
        assert_eq!(
            CronJob::personal("alice", unread).personal_crontab(),
            Some(Err(CrontabRefusal::Recorded(CrontabProblem::Unreadable)))
        );
    }
}
