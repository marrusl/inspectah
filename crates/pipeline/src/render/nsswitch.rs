//! The Containerfile lines that let the image find its base's accounts.
//!
//! The bases keep most accounts in `/usr/lib/passwd` and `/usr/lib/group`,
//! which only the `altfiles` source reads. A custom authselect profile or a
//! plain `/etc/nsswitch.conf` from a package-mode host usually does not
//! name it, and without it sshd does not start. [`altfiles_edit`] adds it
//! in the image; the file in the config tree stays as the host has it.
//! [`accounts_check`] stops the build when the accounts are still not
//! found.

use inspectah_core::nsswitch::{altfiles_gap, plain_nsswitch};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::advisory::NssDatabase;

use super::containerfile::section;

/// The section for a plain `/etc/nsswitch.conf`.
const SECTION_HEADER: &str = "Name Service Switch";

/// Why the edit is there.
const EDIT_COMMENT: &str = "# The base image's accounts are found only through altfiles";

/// The source most lines end with, and the edit that reads best for them.
const SYSTEMD: &str = "systemd";
const AFTER_SYSTEMD: &str = "s/systemd/systemd altfiles/";

/// The edit for lines that hold nothing after their sources.
const AT_LINE_END: &str = "s/$/ altfiles/";

/// The edit for lines with a comment or an authselect `{include if ...}`
/// or `{exclude if ...}` after their sources.
const BEFORE_TAIL: &str = r"s/( *(\{(in|ex)clude if .*|#.*))?$/ altfiles&/";

/// The `RUN sed` line, with its comment, that adds `altfiles` after the
/// last source of each line of `content` that lacks it, in the image's
/// copy at `path`. Empty when none lacks it. `features` are the selected
/// authselect features; `path` needs no quoting.
pub(super) fn altfiles_edit(content: &str, features: &[&str], path: &str) -> Vec<String> {
    let databases = altfiles_gap(content, features).without_altfiles;
    let address = match databases.as_slice() {
        [] => return Vec::new(),
        [one] => format!("/^{}:/", one.name()),
        _ => "/^(passwd|group):/".to_owned(),
    };
    let edit = substitution(content, &databases);
    vec![
        EDIT_COMMENT.to_owned(),
        format!("RUN sed -i -E '{address}{edit}' {path}"),
    ]
}

/// The simplest substitution that is right for every line of `databases`.
fn substitution(content: &str, databases: &[NssDatabase]) -> &'static str {
    let lines: Vec<(&str, &str)> = content
        .lines()
        .filter(|line| {
            databases.iter().any(|d| {
                line.strip_prefix(d.name())
                    .is_some_and(|l| l.starts_with(':'))
            })
        })
        .map(split_tail)
        .collect();
    let ends_with_its_only_systemd = |sources: &str| {
        sources
            .trim_end()
            .strip_suffix(SYSTEMD)
            .is_some_and(|rest| !rest.contains(SYSTEMD))
    };
    if lines.iter().all(|(s, _)| ends_with_its_only_systemd(s)) {
        AFTER_SYSTEMD
    } else if lines.iter().all(|(_, tail)| tail.is_empty()) {
        AT_LINE_END
    } else {
        BEFORE_TAIL
    }
}

/// `line` up to the end of its sources, and the comment or line operator
/// after them.
fn split_tail(line: &str) -> (&str, &str) {
    let end = ["#", "{include if ", "{exclude if "]
        .iter()
        .filter_map(|start| line.find(start))
        .min()
        .unwrap_or(line.len());
    line.split_at(end)
}

/// The check that the image finds its base's accounts. `bin` is in
/// `/usr/lib/passwd` and `/usr/lib/group` and in neither file in `/etc`.
/// `file` is where to change the sources, as the message names it.
pub(super) fn accounts_check(file: &str) -> Vec<String> {
    vec![
        "# Stop here if the image cannot find its base's accounts".to_owned(),
        "RUN getent passwd bin && getent group bin \\".to_owned(),
        format!(
            "    || {{ echo \"The base image's accounts are not found, so sshd would not start. \
             In {file}, give passwd: and group: one line each, with altfiles as a source and no \
             [NOTFOUND=return] before it, then build again.\" >&2; exit 1; }}"
        ),
    ]
}

/// The section for a plain `/etc/nsswitch.conf` the export carries: the
/// edit if it needs one, and the check. Empty when authselect writes the
/// file or no included row carries it.
pub(super) fn plain_nsswitch_lines(snap: &InspectionSnapshot) -> Vec<String> {
    let Some(entry) = snap.config.as_ref().and_then(|c| plain_nsswitch(&c.files)) else {
        return Vec::new();
    };
    let mut body = altfiles_edit(&entry.content, &[], &entry.path);
    body.extend(accounts_check(&format!("config{}", entry.path)));
    section(SECTION_HEADER, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the rendered `RUN sed` line makes of `content`, run without
    /// `-i`, which GNU and BSD `sed` read differently.
    fn run_edit(content: &str, edit: &[String]) -> String {
        let command = edit
            .last()
            .and_then(|l| l.strip_prefix("RUN sed -i -E "))
            .and_then(|l| l.strip_suffix(" FILE"))
            .expect("a sed line");
        let dir = tempfile::tempdir().expect("a directory");
        let file = dir.path().join("nsswitch.conf");
        std::fs::write(&file, content).expect("the file is written");
        let out = std::process::Command::new("sh")
            .args(["-c", &format!("sed -E {command} \"$0\"")])
            .arg(&file)
            .output()
            .expect("sed runs");
        assert!(out.status.success(), "{command}: {out:?}");
        String::from_utf8(out.stdout).expect("text")
    }

    /// The real `sed` adds `altfiles` after the last source, whatever the
    /// line looks like, and leaves the other databases alone.
    #[test]
    fn the_edit_adds_altfiles_after_the_last_source() {
        for (before, after) in [
            ("files systemd", "files systemd altfiles"),
            ("files sss systemd", "files sss systemd altfiles"),
            ("sss files", "sss files altfiles"),
            (
                "files [SUCCESS=merge] systemd",
                "files [SUCCESS=merge] systemd altfiles",
            ),
            (
                "files [SUCCESS=merge] sss [SUCCESS=merge] systemd",
                "files [SUCCESS=merge] sss [SUCCESS=merge] systemd altfiles",
            ),
            ("compat", "compat altfiles"),
            ("files  # local only", "files altfiles  # local only"),
            (
                "files systemd # not systemd",
                "files systemd altfiles # not systemd",
            ),
            (
                "systemd files systemd # twice",
                "systemd files systemd altfiles # twice",
            ),
            (
                r#"files {include if "with-x"}"#,
                r#"files altfiles {include if "with-x"}"#,
            ),
            // The passwd and group lines of authselect's sssd template on
            // RHEL 9.8, then on RHEL 10.2.
            (
                r#"{if "with-files-domain":sss files|files sss} systemd   {exclude if "with-custom-passwd"}"#,
                r#"{if "with-files-domain":sss files|files sss} systemd altfiles   {exclude if "with-custom-passwd"}"#,
            ),
            (
                r#"{if "with-files-domain":sss [SUCCESS=merge] files [SUCCESS=merge]|files [SUCCESS=merge] sss [SUCCESS=merge]} systemd   {exclude if "with-custom-group"}"#,
                r#"{if "with-files-domain":sss [SUCCESS=merge] files [SUCCESS=merge]|files [SUCCESS=merge] sss [SUCCESS=merge]} systemd altfiles   {exclude if "with-custom-group"}"#,
            ),
            (
                r#"{if "with-tlog":sss }files {if "with-altfiles":altfiles }{if not "with-tlog":sss }systemd"#,
                r#"{if "with-tlog":sss }files {if "with-altfiles":altfiles }{if not "with-tlog":sss }systemd altfiles"#,
            ),
            (
                r#"{if "with-tlog":sss [SUCCESS=merge] }files [SUCCESS=merge] {if "with-altfiles":altfiles [SUCCESS=merge] }{if not "with-tlog":sss [SUCCESS=merge] }systemd"#,
                r#"{if "with-tlog":sss [SUCCESS=merge] }files [SUCCESS=merge] {if "with-altfiles":altfiles [SUCCESS=merge] }{if not "with-tlog":sss [SUCCESS=merge] }systemd altfiles"#,
            ),
        ] {
            let lines = |sources: &str| {
                format!(
                    "# passwd: in a comment\npasswd:     {sources}\nshadow:     files systemd\n\
                     group:\t{sources}\ngshadow: files systemd\ninitgroups: files systemd\n"
                )
            };
            let content = lines(before);
            let features = ["with-x"];
            let edit = altfiles_edit(&content, &features, "FILE");
            let edited = run_edit(&content, &edit);
            assert_eq!(edited, lines(after), "{edit:?}");
            assert!(altfiles_edit(&edited, &features, "FILE").is_empty());
        }
    }

    /// Each line gets what it needs when the two differ, and only the line
    /// that lacks the source is edited.
    #[test]
    fn only_a_line_that_lacks_altfiles_is_edited() {
        for (content, want) in [
            (
                "passwd: files altfiles\ngroup: files systemd\n",
                "passwd: files altfiles\ngroup: files systemd altfiles\n",
            ),
            ("passwd: sss files\n", "passwd: sss files altfiles\n"),
            (
                "passwd: files systemd\ngroup: compat # x\n",
                "passwd: files systemd altfiles\ngroup: compat altfiles # x\n",
            ),
        ] {
            let edit = altfiles_edit(content, &[], "FILE");
            assert_eq!(run_edit(content, &edit), want, "{edit:?}");
        }
        assert!(altfiles_edit("hosts: files\n", &[], "FILE").is_empty());
    }

    /// The form a custom profile's lines get is the one a person would
    /// write.
    #[test]
    fn the_command_is_the_simplest_that_fits() {
        for (content, command) in [
            (
                "passwd: files sss systemd\ngroup: files systemd {exclude if \"x\"}\n",
                "RUN sed -i -E '/^(passwd|group):/s/systemd/systemd altfiles/' FILE",
            ),
            (
                "passwd: compat\n",
                "RUN sed -i -E '/^passwd:/s/$/ altfiles/' FILE",
            ),
        ] {
            let edit = altfiles_edit(content, &[], "FILE");
            assert_eq!(edit.last().map(String::as_str), Some(command));
        }
    }
}
