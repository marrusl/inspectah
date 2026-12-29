//! The job lines of a crontab. The refine page shows them and the scan
//! checks their commands for credentials, both from [`cron_lines`].

use serde::{Deserialize, Serialize};

/// The schedule of a job that runs when cron starts.
const AT_BOOT: &str = "@reboot";
/// Before a schedule: cron does not log the job.
const NO_LOG: char = '-';
/// The fields of a shortcut schedule such as `@daily`.
const SHORTCUT_FIELDS: usize = 1;
/// The fields of any other schedule: minute to day of week.
const SCHEDULE_FIELDS: usize = 5;

/// Whether a crontab's jobs name the user they run as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrontabFormat {
    /// `/etc/crontab` and `/etc/cron.d`: a user between the schedule and
    /// the command.
    System,
    /// A personal crontab: its jobs run as the user it is named for.
    Personal,
}

/// One job of a crontab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CronLine {
    /// The schedule, its fields one space apart: `0 2 * * *`, `@daily`.
    pub schedule: String,
    /// The user the line names. Absent in a personal crontab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The rest of the line, as the file has it.
    pub command: String,
}

impl CronLine {
    /// Whether the job runs when cron starts, not at a time.
    pub fn runs_at_boot(&self) -> bool {
        self.schedule == AT_BOOT
    }
}

/// The jobs in the crontab `text`, in its order. A line is a job when it
/// opens with a digit, `*` or `@`, after at most one `-`, and has a command;
/// every other line is a comment, a variable, or one cron refuses. The `-`
/// tells cron not to log the job and is not part of its schedule.
pub fn cron_lines(text: &str, format: CrontabFormat) -> impl Iterator<Item = CronLine> + '_ {
    text.lines().filter_map(move |line| {
        let line = line.trim();
        let line = line.strip_prefix(NO_LOG).unwrap_or(line);
        let schedule_fields = match line.chars().next()? {
            '@' => SHORTCUT_FIELDS,
            '*' | '0'..='9' => SCHEDULE_FIELDS,
            _ => return None,
        };
        let mut rest = line;
        let schedule: Vec<&str> = std::iter::from_fn(|| next_field(&mut rest))
            .take(schedule_fields)
            .collect();
        let user = match format {
            CrontabFormat::System => Some(next_field(&mut rest)?.to_owned()),
            CrontabFormat::Personal => None,
        };
        (!rest.is_empty()).then(|| CronLine {
            schedule: schedule.join(" "),
            user,
            command: rest.to_owned(),
        })
    })
}

/// Take the first field off `rest`, with the whitespace after it.
fn next_field<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (field, tail) = rest.split_at(end);
    *rest = tail.trim_start();
    (!field.is_empty()).then_some(field)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_line_is_its_schedule_user_and_command() {
        use CrontabFormat::{Personal, System};
        type Job<'a> = (&'a str, Option<&'a str>, &'a str);
        let cases: &[(CrontabFormat, &str, Option<Job>)] = &[
            (
                System,
                "0 2 * * * root /usr/bin/backup  --to  /srv",
                Some(("0 2 * * *", Some("root"), "/usr/bin/backup  --to  /srv")),
            ),
            (
                System,
                "\t*/5\t* * *  mon alice  run %in put ",
                Some(("*/5 * * * mon", Some("alice"), "run %in put")),
            ),
            (
                System,
                "@reboot bob /opt/start",
                Some(("@reboot", Some("bob"), "/opt/start")),
            ),
            (
                Personal,
                "0 2 * * * root /usr/bin/x",
                Some(("0 2 * * *", None, "root /usr/bin/x")),
            ),
            (Personal, "@daily x", Some(("@daily", None, "x"))),
            (
                System,
                "-*/5 * * * * root /opt/x",
                Some(("*/5 * * * *", Some("root"), "/opt/x")),
            ),
            (
                Personal,
                "-0 2 * * * /opt/x -v",
                Some(("0 2 * * *", None, "/opt/x -v")),
            ),
            (
                Personal,
                "-@reboot /opt/x",
                Some(("@reboot", None, "/opt/x")),
            ),
            (System, "--0 2 * * * root x", None),
            (System, "- 0 2 * * * root x", None),
            (System, "-MAILTO=root", None),
            (System, "-", None),
            (System, "@daily root", None),
            (Personal, "0 2 * * *", None),
            (System, "0 2 *", None),
            (System, "# 0 2 * * * root x", None),
            (System, "MAILTO=root", None),
            (System, "", None),
        ];
        for (format, line, expected) in cases {
            let jobs: Vec<CronLine> = cron_lines(line, *format).collect();
            let found: Vec<Job> = jobs
                .iter()
                .map(|j| (j.schedule.as_str(), j.user.as_deref(), j.command.as_str()))
                .collect();
            assert_eq!(
                found,
                expected.iter().copied().collect::<Vec<_>>(),
                "{line}"
            );
        }
    }

    #[test]
    fn only_a_reboot_job_runs_at_boot() {
        let text = "@reboot a\n@daily b\n0 0 * * * @reboot\n";
        let at_boot: Vec<bool> = cron_lines(text, CrontabFormat::Personal)
            .map(|job| job.runs_at_boot())
            .collect();
        assert_eq!(at_boot, [true, false, false]);
    }
}
