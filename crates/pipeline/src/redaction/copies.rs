//! The snapshot holds some files twice: once in the configuration section,
//! and once in the section of an inspector that reads them for itself. A
//! value in such a file is listed and counted once.
//!
//! A finding carries no matched text, so equal findings do not prove the
//! same value. They are taken as the same only when both copies of the file
//! read the same. Copies that differ keep every finding, since a missing row
//! is worse than a second one.

use std::collections::HashMap;

use inspectah_core::types::redaction::RedactionFinding;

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

#[cfg(test)]
mod tests {
    use super::Copies;
    use crate::redaction::{RedactOptions, redact};
    use crate::render::secrets::render_secrets_review;
    use inspectah_core::snapshot::InspectionSnapshot;
    use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
    use inspectah_core::types::redaction::{
        Confidence, DetectionMethod, RedactionFinding, RedactionKind,
    };
    use inspectah_core::types::rpm::{RepoFile, RpmSection};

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

    /// A later copy of the same text can be scanned with more patterns, so
    /// what only it finds is listed and counted, at the line of a value found
    /// before too.
    #[test]
    fn a_later_scan_of_the_same_text_adds_what_only_it_finds() {
        let found = |line, pattern: &str| RedactionFinding {
            path: "/etc/app/app.conf".into(),
            source: "pattern".into(),
            kind: RedactionKind::Inline,
            pattern: pattern.into(),
            remediation: String::new(),
            line: Some(line),
            replacement: None,
            detection_method: DetectionMethod::Pattern,
            confidence: Some(Confidence::High),
            finding_kind: None,
        };
        let mut copies = Copies::default();
        let mut snap = InspectionSnapshot::new();
        for scan in [
            vec![found(1, "password")],
            vec![
                found(1, "password"),
                found(1, "password"),
                found(1, "awskey"),
                found(3, "password"),
            ],
            vec![found(1, "awskey"), found(4, "password")],
        ] {
            let new = copies.not_yet_found("/etc/app/app.conf", "the same text", scan);
            snap.redactions.extend(new);
        }
        let md = render_secrets_review(&snap);
        let rows: Vec<&str> = md
            .lines()
            .filter(|l| l.contains("| redacted inline |"))
            .map(|l| l.split(" | redacted").next().unwrap())
            .collect();
        let want = [
            "| 1 | `password`",
            "| 1 | `password`",
            "| 1 | `awskey`",
            "| 3 | `password`",
            "| 4 | `password`",
        ];
        assert_eq!(rows, want, "{md}");
        assert!(
            md.contains("\n> 5 replaced with a placeholder, in 1 file\n"),
            "{md}"
        );
    }
}
