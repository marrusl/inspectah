//! What redaction did about its findings, counted one way for every
//! report that shows a number: the README, both audit reports and
//! `secrets-review.md`.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::redaction::{Confidence, RedactionFinding, RedactionKind};

/// What a reader can take from a list with findings in it.
pub(super) const LIST_IS_PARTIAL: &str =
    "This lists what inspectah's known patterns found; a secret in another form is not listed.";
/// What a reader can take from a list with none.
pub(super) const NOTHING_FOUND: &str =
    "inspectah's known patterns found nothing here; a secret in another form is not listed.";

/// What redaction did about one finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    /// A placeholder stands where the value was.
    Replaced,
    /// The value is gone and nothing marks where it was.
    Removed,
    /// The whole file is left out of the image.
    LeftOut,
    /// The value is still there, because `--preserve` asked for it.
    Kept,
    /// Someone has to look: redaction did not confirm that it replaced the
    /// value, or that there is one.
    ToCheck,
    /// A collector's hint whose value redaction confirmed it replaced. The
    /// replacement has a finding of its own, so this one is not counted.
    AlreadyReplaced,
}

impl Outcome {
    pub(super) fn of(finding: &RedactionFinding) -> Self {
        match finding.kind {
            RedactionKind::Inline => Self::Replaced,
            RedactionKind::Removed => Self::Removed,
            RedactionKind::Excluded => Self::LeftOut,
            RedactionKind::Kept => Self::Kept,
            // Redaction raises a hint to High only when it is resolved.
            RedactionKind::Flagged if finding.confidence == Some(Confidence::High) => {
                Self::AlreadyReplaced
            }
            RedactionKind::Flagged => Self::ToCheck,
        }
    }
}

/// The findings the reports list. One with no source names no pass that
/// recorded it, so it is neither listed nor counted.
pub(super) fn listed(snap: &InspectionSnapshot) -> impl Iterator<Item = &RedactionFinding> {
    snap.redactions.iter().filter(|f| !f.source.is_empty())
}

/// How many findings had each outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FindingCounts {
    pub(super) replaced: usize,
    pub(super) removed: usize,
    pub(super) left_out: usize,
    pub(super) kept: usize,
    pub(super) to_check: usize,
}

impl FindingCounts {
    pub(super) fn of(snap: &InspectionSnapshot) -> Self {
        let mut counts = Self::default();
        for finding in listed(snap) {
            match Outcome::of(finding) {
                Outcome::Replaced => counts.replaced += 1,
                Outcome::Removed => counts.removed += 1,
                Outcome::LeftOut => counts.left_out += 1,
                Outcome::Kept => counts.kept += 1,
                Outcome::ToCheck => counts.to_check += 1,
                Outcome::AlreadyReplaced => {}
            }
        }
        counts
    }

    /// The groups that are not zero, as one phrase; `None` when all are.
    pub(super) fn summary(self) -> Option<String> {
        let groups: Vec<String> = [
            (self.replaced, "replaced with a placeholder"),
            (self.removed, "removed without a placeholder"),
            (self.left_out, "left out of the image"),
            (self.kept, "kept because of --preserve"),
            (self.to_check, "for you to check"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        (!groups.is_empty()).then(|| groups.join(", "))
    }

    /// The short form for a badge: what was redacted, what was kept and
    /// what is left to check, each only when there is some, and `0` for
    /// none.
    pub(super) fn badge(self) -> String {
        let redacted = self.replaced + self.removed + self.left_out;
        let mut groups = Vec::new();
        if redacted > 0 || self.kept + self.to_check == 0 {
            groups.push(redacted.to_string());
        }
        for (n, what) in [(self.kept, "kept"), (self.to_check, "to check")] {
            if n > 0 {
                groups.push(format!("{n} {what}"));
            }
        }
        groups.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;
    use inspectah_core::types::redaction::DetectionMethod;

    fn finding(path: &str, kind: RedactionKind, confidence: Confidence) -> RedactionFinding {
        RedactionFinding {
            path: path.into(),
            source: "pattern".into(),
            kind,
            pattern: "password".into(),
            remediation: "a recorded reason".into(),
            line: None,
            replacement: None,
            detection_method: DetectionMethod::Pattern,
            confidence: Some(confidence),
            finding_kind: None,
        }
    }

    /// `replaced`, `removed`, `left_out`, `kept`, `to_check` and `already`
    /// findings, each in a file of its own.
    fn snapshot(
        [replaced, removed, left_out, kept, to_check, already]: [usize; 6],
    ) -> InspectionSnapshot {
        use Confidence::{High, Medium};
        use RedactionKind::{Excluded, Flagged, Inline, Kept, Removed};
        let mut snap = InspectionSnapshot::new();
        for (n, name, kind, confidence) in [
            (replaced, "replaced", Inline, High),
            (removed, "removed", Removed, High),
            (left_out, "left-out", Excluded, High),
            (kept, "kept", Kept, High),
            (to_check, "to-check", Flagged, Medium),
            (already, "already", Flagged, High),
        ] {
            snap.redactions.extend(
                (0..n).map(|i| finding(&format!("/etc/{name}-{i}"), kind.clone(), confidence)),
            );
        }
        snap
    }

    /// Every report gives the same numbers, names a group only when it has
    /// one, and never counts a finding to check as redacted.
    #[test]
    fn every_report_counts_findings_the_same_way() {
        for (counts, summary, badge) in [
            (
                [3, 1, 2, 5, 4, 1],
                "3 replaced with a placeholder, 1 removed without a placeholder, 2 left out of \
                 the image, 5 kept because of --preserve, 4 for you to check",
                "6, 5 kept, 4 to check",
            ),
            ([3, 0, 0, 0, 0, 2], "3 replaced with a placeholder", "3"),
            ([0, 1, 0, 0, 0, 0], "1 removed without a placeholder", "1"),
            ([0, 0, 2, 0, 0, 0], "2 left out of the image", "2"),
            ([0, 0, 0, 5, 0, 0], "5 kept because of --preserve", "5 kept"),
            ([0, 0, 0, 0, 4, 0], "4 for you to check", "4 to check"),
        ] {
            let mut fleet = snapshot(counts);
            fleet.aggregate_meta = Some(AggregateSnapshotMeta {
                label: "web".into(),
                host_count: 2,
                hostnames: vec!["web-1".into(), "web-2".into()],
                merged_at: String::new(),
                baseline_provisional: false,
                section_host_counts: Default::default(),
                hosts: Vec::new(),
            });
            for snap in [snapshot(counts), fleet] {
                let files = snap.redactions.len();
                let files = format!("{files} {}", if files == 1 { "file" } else { "files" });
                let review = super::super::secrets::render_secrets_review(&snap);
                assert!(
                    review.contains(&format!("> {summary}, in {files}\n")),
                    "{review}"
                );
                assert!(review.contains(LIST_IS_PARTIAL), "{review}");
                let audit = super::super::audit::render_audit(&snap, &Default::default());
                assert!(
                    audit.contains(&format!(
                        "\n{summary}. See `secrets-review.md` for details.\n"
                    )),
                    "{audit}"
                );
                let html =
                    super::super::report::render_report(&snap, &RenderContext { target: None });
                let html = html.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(html.contains(&format!(">{summary}. See secrets-review.md")));
                assert!(html.contains(&format!(r#"Redactions <span class="badge">({badge})"#)));
                let unit = if counts[3] + counts[4] == 0 {
                    " items"
                } else {
                    ""
                };
                assert!(html.contains(&format!("hidden> [{badge}{unit}] <")));
                let readme = super::super::readme::render_readme(&snap);
                for (label, n) in [
                    ("Secrets replaced with a placeholder", counts[0]),
                    ("Secrets removed without a placeholder", counts[1]),
                    ("Secrets left out of the image", counts[2]),
                    ("Secrets kept because of `--preserve`", counts[3]),
                    ("Possible secrets for you to check", counts[4]),
                ] {
                    assert_eq!(readme.contains(label), n > 0, "{readme}");
                    assert_eq!(readme.contains(&format!("| {label} | {n} |")), n > 0);
                }
            }
        }
    }

    /// With no findings each report says what that means, not a zero.
    #[test]
    fn no_findings_reads_as_nothing_found_not_as_clean() {
        let snap = InspectionSnapshot::new();
        let html = super::super::report::render_report(&snap, &RenderContext { target: None });
        assert!(
            html.replace("&#x27;", "'").contains(NOTHING_FOUND),
            "{html}"
        );
        assert!(!super::super::readme::render_readme(&snap).contains("secrets for you"));
        assert!(
            !super::super::audit::render_audit(&snap, &Default::default())
                .contains("## Redactions")
        );
    }

    /// A hint redaction resolved is not a second finding: the value it is
    /// about is counted once, as replaced. One it left is to check.
    #[test]
    fn a_resolved_hint_is_not_counted_twice() {
        use crate::redaction::{RedactOptions, redact};
        use inspectah_core::types::kernelboot::KernelBootSection;
        use inspectah_core::types::redaction::RedactionHint;
        let hint = |name: &str| RedactionHint {
            path: "/proc/cmdline".into(),
            reason: format!("kernel cmdline contains sensitive parameter: {name}"),
            confidence: Some(Confidence::High),
        };
        let mut snap = InspectionSnapshot::new();
        snap.kernel_boot = Some(KernelBootSection {
            cmdline: "ro password=hunter2 rd.luks.key=/k".into(),
            ..Default::default()
        });
        snap.redaction_hints = vec![hint("password"), hint("rd.luks.key")];
        redact(&mut snap, &RedactOptions::default());
        assert_eq!(
            FindingCounts::of(&snap),
            FindingCounts {
                replaced: 1,
                to_check: 1,
                ..Default::default()
            },
            "{:#?}",
            snap.redactions
        );
        let review = super::super::secrets::render_secrets_review(&snap);
        for row in [
            "| -- | `inspector_hint` | for you to check: `kernel cmdline contains sensitive \
             parameter: rd.luks.key` | not confirmed |",
            "| -- | `inspector_hint` | already replaced: `kernel cmdline contains sensitive \
             parameter: password` | see the other rows |",
        ] {
            assert!(review.contains(row), "{review}");
        }
    }

    /// A hash that `--preserve` kept is still in the export, so no report
    /// says it was replaced.
    #[test]
    fn a_kept_hash_is_not_reported_as_replaced() {
        use crate::redaction::{RedactOptions, redact};
        use inspectah_core::types::users::UserGroupSection;
        const ROW: &str = "alice:$6$FakeSalt$FakeHash0123456789:19000:0:99999:7:::";
        let mut snap = InspectionSnapshot::new();
        snap.sensitive_snapshot = true;
        snap.preserved_credentials = true;
        snap.users_groups = Some(UserGroupSection {
            shadow_entries: vec![ROW.into()],
            ..Default::default()
        });
        redact(&mut snap, &RedactOptions::default());
        assert_eq!(snap.users_groups.as_ref().unwrap().shadow_entries, [ROW]);
        assert_eq!(
            FindingCounts::of(&snap),
            FindingCounts {
                kept: 1,
                ..Default::default()
            }
        );
        let review = super::super::secrets::render_secrets_review(&snap);
        for text in [
            "> 1 kept because of --preserve, in 1 file\n",
            "| -- | `shadow_hash` | kept because of `--preserve` | nothing | pattern |",
            "The hashes marked as kept are the host's real ones",
        ] {
            assert!(review.contains(text), "{review}");
        }
        assert!(!review.contains("REDACTED"), "{review}");
    }

    /// Files with something to check come first, each group by path, and a
    /// file with nothing left to check does not count as one.
    #[test]
    fn files_to_check_come_first_in_the_review() {
        use RedactionKind::{Flagged, Inline};
        let mut snap = InspectionSnapshot::new();
        snap.redactions = vec![
            finding("/etc/a", Inline, Confidence::High),
            finding("/etc/b", Flagged, Confidence::High),
            finding("/etc/y", Flagged, Confidence::Low),
            finding("/etc/c", Inline, Confidence::High),
            finding("/etc/c", Flagged, Confidence::Medium),
        ];
        let review = super::super::secrets::render_secrets_review(&snap);
        let order: Vec<&str> = review
            .lines()
            .filter_map(|l| l.strip_prefix("## "))
            .collect();
        assert_eq!(order, ["`/etc/c`", "`/etc/y`", "`/etc/a`", "`/etc/b`"]);
    }
}
