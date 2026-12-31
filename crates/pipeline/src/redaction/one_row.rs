//! One row for one value: the snapshot holds some files twice, and a
//! collector hints at lines the patterns read as well, so one value in one
//! file could be listed and counted twice.
//!
//! A finding carries no matched text, so equal findings do not prove the
//! same value. A row goes only when the texts prove it: two copies of a file
//! that read the same ([`Copies`]), or a hinted line on which a placeholder
//! stands for all the hint is about ([`HintedLine`]). Anything else keeps
//! both rows, since a missing row is worse than a second one.

use std::collections::{HashMap, HashSet};

use inspectah_collect::inspectors::{containers, network, nonrpm, scheduled, units, users};
use inspectah_core::crontab::{CrontabFormat, cron_lines};
use inspectah_core::redaction::URL_CREDENTIAL_MASK;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::redaction::{RedactionFinding, RedactionKind};
use inspectah_core::types::scheduled::Crontab;

use super::patterns::is_crontab;
use crate::render::secrets::group_key;

/// The files scanned so far that had findings: each text as read, by file,
/// with the findings recorded for it.
#[derive(Default)]
pub(super) struct Copies(HashMap<String, Vec<(String, Vec<RedactionFinding>)>>);

impl Copies {
    /// Record `found`, the findings in `text`, a whole copy of the file at
    /// `path` as read, and return those no earlier copy with the same text
    /// has, one for one: two values on one line are two equal findings, and
    /// both stay. A copy with another text keeps every finding.
    pub(super) fn not_yet_found(
        &mut self,
        path: &str,
        text: &str,
        mut found: Vec<RedactionFinding>,
    ) -> Vec<RedactionFinding> {
        if found.is_empty() {
            return found;
        }
        let copies = self.0.entry(group_key(path)).or_default();
        let Some((_, recorded)) = copies.iter_mut().find(|(read, _)| read == text) else {
            copies.push((text.to_owned(), found.clone()));
            return found;
        };
        let mut unmatched: Vec<&RedactionFinding> = recorded.iter().collect();
        found.retain(|finding| {
            // The sections spell a path with or without its leading `/`.
            let earlier = unmatched.iter().position(|earlier| {
                **earlier
                    == RedactionFinding {
                        path: earlier.path.clone(),
                        ..finding.clone()
                    }
            });
            earlier.map(|i| unmatched.swap_remove(i)).is_none()
        });
        recorded.extend(found.iter().cloned());
        found
    }
}

/// How the value a hint is about stands on its line.
#[derive(Clone, Copy)]
enum HintedValue {
    /// The line is one assignment, and the value is the rest of it.
    Assignment,
    /// The line holds a command, and the value is an argument. The
    /// collector's own check says what in a text it hints at.
    Argument(fn(&str) -> Option<String>),
    /// The value is the user information of the line's one URL.
    UrlLogin,
}

/// A line of a file a collector hinted at, as read.
pub(super) struct HintedLine {
    /// The file, as its snapshot row spells it.
    pub(super) path: String,
    /// The line, from 1.
    line: usize,
    text: String,
    /// How many lines the file has: a pass that joins lines moves the rest.
    lines_in_file: usize,
    /// The hint's reason, in the collector's words.
    pub(super) reason: String,
    value: HintedValue,
}

impl HintedLine {
    /// Every hinted line of the files `snapshot` holds whole, by the check
    /// the collector made. Ask before a pass changes their text.
    /// `sudo_rules` and `timer_commands` are the texts kept apart from their
    /// file, each with the file and line it is from.
    pub(super) fn of<'a>(
        snapshot: &InspectionSnapshot,
        sudo_rules: impl Iterator<Item = (&'a str, &'a str, usize)>,
        timer_commands: impl Iterator<Item = (&'a str, &'a str, usize)>,
    ) -> Vec<Self> {
        let config = || snapshot.config.iter().flat_map(|c| &c.files);
        let mut hinted = Vec::new();
        for (texts, check) in [
            (
                sudo_rules.collect::<Vec<_>>(),
                users::sudo_rule_hint as fn(&str) -> Option<String>,
            ),
            (timer_commands.collect(), scheduled::command_hint),
        ] {
            for (text, path, line) in texts {
                let Some(file) = config().find(|file| file.path == path) else {
                    continue;
                };
                hinted.extend(check(text).map(|reason| Self {
                    path: path.to_owned(),
                    line,
                    text: text.to_owned(),
                    lines_in_file: file.content.lines().count(),
                    reason,
                    value: HintedValue::Argument(check),
                }));
            }
        }

        let mut whole = |path: &str, text: &str, value, check: &dyn Fn(&str) -> Option<String>| {
            let lines_in_file = text.lines().count();
            hinted.extend(text.lines().zip(1..).filter_map(|(text, line)| {
                Some(Self {
                    path: path.to_owned(),
                    line,
                    text: text.to_owned(),
                    lines_in_file,
                    reason: check(text)?,
                    value,
                })
            }));
        };
        let command = HintedValue::Argument(scheduled::command_hint);
        let job = |format| {
            move |line: &str| {
                let job = cron_lines(line, format).next()?;
                scheduled::command_hint(&job.command)
            }
        };
        for file in config().filter(|file| is_crontab(&group_key(&file.path))) {
            whole(
                &file.path,
                &file.content,
                command,
                &job(CrontabFormat::System),
            );
        }
        for cron_job in snapshot.scheduled_tasks.iter().flat_map(|s| &s.cron_jobs) {
            if let Some(Crontab::Text(text)) = &cron_job.crontab {
                let path = cron_job.host_path();
                whole(&path, text, command, &job(CrontabFormat::Personal));
            }
        }
        let proxies = snapshot.network.iter().flat_map(|n| &n.proxy);
        let proxy_files: HashSet<_> = proxies.map(|entry| group_key(&entry.source)).collect();
        for file in config().filter(|file| proxy_files.contains(&group_key(&file.path))) {
            whole(
                &file.path,
                &file.content,
                HintedValue::UrlLogin,
                &network::proxy_line_hint,
            );
            whole(
                &file.path,
                &file.content,
                HintedValue::Assignment,
                &network::dnf_proxy_line_hint,
            );
        }
        for file in snapshot.non_rpm_software.iter().flat_map(|s| &s.env_files) {
            whole(
                &file.path,
                &file.content,
                HintedValue::Assignment,
                &|line| nonrpm::env_line_hint(line).map(|(reason, _)| reason),
            );
        }
        for file in snapshot.units.iter().flat_map(|s| &s.drop_ins) {
            whole(
                &file.path,
                &file.content,
                HintedValue::Assignment,
                &units::environment_line_hint,
            );
        }
        for file in snapshot.containers.iter().flat_map(|s| &s.compose_files) {
            if let Some(text) = &file.raw_content {
                whole(
                    &file.path,
                    text,
                    HintedValue::Assignment,
                    &containers::compose_line_hint,
                );
            }
        }
        hinted
    }

    /// Whether the hint adds nothing to `findings`: one of them says that a
    /// value on this line was replaced, and in `redacted`, the file as
    /// redacted, a token `issued` by this run stands for all the hint is
    /// about.
    pub(super) fn is_listed(
        &self,
        redacted: &str,
        findings: &[RedactionFinding],
        issued: &HashSet<String>,
    ) -> bool {
        if redacted.lines().count() != self.lines_in_file || may_go_on(&self.text) {
            return false;
        }
        let Some(redacted) = redacted.lines().nth(self.line - 1) else {
            return false;
        };
        let key = group_key(&self.path);
        let line = i32::try_from(self.line).ok();
        findings
            .iter()
            .any(|f| f.kind == RedactionKind::Inline && f.line == line && group_key(&f.path) == key)
            && match self.value {
                HintedValue::Assignment => assigns_a_token(redacted, issued),
                HintedValue::UrlLogin => has_a_masked_login(redacted),
                HintedValue::Argument(check) => check(&without_tokens(redacted, issued)).is_none(),
            }
    }
}

/// Whether a value on `line`, as read, may go on where no single line shows
/// it: after an escaped space, past a line break inside quotes, or in a word
/// a trailing `\` joins to the next line.
fn may_go_on(line: &str) -> bool {
    let line = line.trim_end();
    let joins_next = line
        .strip_suffix('\\')
        .is_some_and(|rest| !rest.ends_with(char::is_whitespace));
    joins_next
        || line.contains("\\ ")
        || ['"', '\'']
            .iter()
            .any(|q| line.matches(*q).count() % 2 == 1)
}

/// `word` without the quotes around it, when they match.
fn unquoted(word: &str) -> &str {
    ['"', '\'']
        .iter()
        .find_map(|q| word.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(word)
}

/// Whether `line` sets one name and nothing else, to a token in `issued`:
/// `NAME=TOKEN`, `Environment="NAME=TOKEN"`, `- NAME=TOKEN`, `NAME: TOKEN`.
fn assigns_a_token(line: &str, issued: &HashSet<String>) -> bool {
    let mut line = line.trim();
    for opening in ["Environment=", "- ", "export "] {
        line = line.strip_prefix(opening).unwrap_or(line).trim_start();
    }
    unquoted(line)
        .split_once(['=', ':'])
        .is_some_and(|(name, value)| {
            unquoted(name.trim())
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
                && issued.contains(unquoted(value.trim()))
        })
}

/// Whether `line` has one URL, and its user information is all masked.
fn has_a_masked_login(line: &str) -> bool {
    let mut urls = line.split("://").skip(1);
    let (Some(url), None) = (urls.next(), urls.next()) else {
        return false;
    };
    url.rsplit_once('@')
        .is_some_and(|(login, _)| login.split(':').all(|part| part == URL_CREDENTIAL_MASK))
}

/// `line` without each argument that is a token in `issued` and the name or
/// flag it belongs to: `--token TOKEN`, `--token=TOKEN`, `NAME=TOKEN`.
fn without_tokens(line: &str, issued: &HashSet<String>) -> String {
    // In a sudo rule a comma ends the command.
    let is_token = |word: &str| issued.contains(unquoted(word.strip_suffix(',').unwrap_or(word)));
    let words: Vec<&str> = line.split_whitespace().collect();
    let left = words.iter().enumerate().filter(|(i, word)| {
        let next_is_token = words.get(i + 1).is_some_and(|next| is_token(next));
        let assigns = unquoted(word)
            .split_once(['=', ':'])
            .is_some_and(|(_, value)| is_token(value));
        !(is_token(word) || assigns || word.starts_with('-') && next_is_token)
    });
    left.map(|(_, word)| *word).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redaction::{RedactOptions, redact};
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::nonrpm::NonRpmSoftwareSection;
    use inspectah_core::types::redaction::{Confidence, RedactionHint};
    use inspectah_core::types::rpm::{RepoFile, RpmSection};
    use inspectah_core::types::users::UserGroupSection;

    fn file(path: &str, content: &str) -> ConfigFileEntry {
        ConfigFileEntry {
            path: path.into(),
            content: content.into(),
            ..Default::default()
        }
    }

    /// Two copies of a file that do not read the same can hold different
    /// values on one line, so each keeps its finding.
    #[test]
    fn copies_that_differ_keep_every_finding() {
        const PATH: &str = "/etc/yum.repos.d/app.repo";
        let text = |value: &str| format!("[app]\npassword={value}\n");
        for (second, findings) in [("fake-one", 1), ("fake-two", 2)] {
            let mut snap = InspectionSnapshot::new();
            snap.config = Some(ConfigSection {
                files: vec![file(PATH, &text("fake-one"))],
                ..Default::default()
            });
            snap.rpm = Some(RpmSection {
                repo_files: vec![RepoFile {
                    path: PATH.into(),
                    content: text(second),
                    ..Default::default()
                }],
                ..Default::default()
            });
            redact(&mut snap, &RedactOptions::default());
            assert_eq!(snap.redactions.len(), findings, "{:?}", snap.redactions);
        }
    }

    /// How many hint rows a file with one hinted line keeps.
    fn hint_rows(mut snap: InspectionSnapshot, path: &str, reason: String) -> usize {
        snap.redaction_hints = vec![RedactionHint {
            path: path.into(),
            reason,
            confidence: Some(Confidence::Medium),
        }];
        redact(&mut snap, &RedactOptions::default());
        let hints = snap.redactions.iter();
        hints.filter(|f| f.source == "inspector_hint").count()
    }

    /// A hint about a sudo rule goes only when nothing it is about is left
    /// in the rule, and nothing of the value can be past the placeholder.
    #[test]
    fn a_sudo_rule_hint_stays_unless_all_of_it_was_replaced() {
        const PATH: &str = "/etc/sudoers.d/app";
        for (command, kept) in [
            ("agent --token fake-1", 0),
            ("agent --token=fake-1 --verbose", 0),
            ("agent --token fake-1, \\", 0),
            ("agent --verbose TOKEN=fake-1", 0),
            // Another match of the collector's check, with no row.
            ("agent --token fake-1 --key-file /etc/app.key", 1),
            ("token-agent --token fake-1", 1),
            // The value may go on.
            ("agent --token fake\\ 1", 1),
            ("agent --token fake-1\\", 1),
            ("agent --token \"fake 1", 1),
            // Nothing was replaced.
            ("agent --token-file /etc/app", 1),
        ] {
            let rule = format!("alice ALL=(root) NOPASSWD: /usr/bin/{command}");
            let mut snap = InspectionSnapshot::new();
            snap.config = Some(ConfigSection {
                files: vec![file(PATH, &format!("# app\n{rule}\n"))],
                ..Default::default()
            });
            snap.users_groups = Some(UserGroupSection {
                sudoers_rules: vec![rule.clone()],
                ..Default::default()
            });
            let reason = users::sudo_rule_hint(&rule).expect("the rule is hinted");
            assert_eq!(hint_rows(snap, PATH, reason), kept, "{command}");
        }
    }

    /// A hint about an assignment goes only when a placeholder is the whole
    /// of its value.
    #[test]
    fn an_assignment_hint_stays_unless_the_whole_value_was_replaced() {
        for (line, kept) in [
            ("DB_PASSWORD=fake-1", 0),
            ("export DB_PASSWORD=\"fake 1\"", 0),
            ("DB_PASSWORD=fake 1", 0),
            ("DB_PASSWORD=\"fake", 1),
            ("DB_PASSWORD=fake\\", 1),
            ("DB_KEY_FILE=/etc/app", 1),
        ] {
            let mut snap = InspectionSnapshot::new();
            snap.non_rpm_software = Some(NonRpmSoftwareSection {
                env_files: vec![file("opt/app/.env", &format!("A=1\n{line}\n"))],
                ..Default::default()
            });
            let (reason, _) = nonrpm::env_line_hint(line).expect("the line is hinted");
            assert_eq!(hint_rows(snap, "opt/app/.env", reason), kept, "{line}");
        }
    }

    /// Only a line that is one assignment of one token is cleared.
    #[test]
    fn a_line_with_more_than_its_token_is_not_cleared() {
        let issued = HashSet::from(["REDACTED_PASSWORD_1".to_owned()]);
        for (line, cleared) in [
            ("Environment=\"A_KEY=REDACTED_PASSWORD_1\"", true),
            ("  - A_KEY=REDACTED_PASSWORD_1", true),
            ("  A_KEY: 'REDACTED_PASSWORD_1'", true),
            ("A_KEY=REDACTED_PASSWORD_1 rest", false),
            ("Environment=A_KEY=x B_KEY=REDACTED_PASSWORD_1", false),
            // The host's own text, spelled like a token.
            ("A_KEY=REDACTED_PASSWORD_2", false),
        ] {
            assert_eq!(assigns_a_token(line, &issued), cleared, "{line}");
        }
    }

    /// A user name or a second URL left as written is not a masked login.
    #[test]
    fn a_login_is_masked_only_when_all_of_it_is() {
        for (line, masked) in [
            ("P=http://[REDACTED]:[REDACTED]@host:1", true),
            ("P=http://user:[REDACTED]@host:1", false),
            ("P=http://[REDACTED]@host http://a:b@host", false),
            ("P=http://host:1", false),
        ] {
            assert_eq!(has_a_masked_login(line), masked, "{line}");
        }
    }
}
