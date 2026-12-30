//! What redaction did about its findings, and what a scan without it left
//! in place, counted one way for every report that shows a number: the
//! README, both audit reports, `secrets-review.md` and the scan's summary.

use std::collections::BTreeSet;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::redaction::{Confidence, InPlaceBasis, RedactionFinding, RedactionKind};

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

/// What a scan with `--no-redaction` left in place, counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPlaceCounts {
    pub(super) possible: usize,
    /// The files that hold them.
    files: usize,
    pub(super) unchecked: usize,
    /// A check stopped, so the list is short by an unknown number.
    pub(super) stopped: bool,
    is_fleet: bool,
}

impl InPlaceCounts {
    /// `None` when redaction ran on every host.
    pub fn of(snap: &InspectionSnapshot) -> Option<Self> {
        let rows = &snap.secrets_in_place;
        let possible = || {
            rows.iter().filter(|row| {
                matches!(
                    row.basis,
                    InPlaceBasis::Matched | InPlaceBasis::Suspected { .. }
                )
            })
        };
        let files: BTreeSet<&str> = possible()
            .map(|row| row.path.trim_start_matches('/'))
            .collect();
        snap.is_unredacted().then(|| Self {
            possible: possible().count(),
            files: files.len(),
            unchecked: rows
                .iter()
                .filter(|row| matches!(row.basis, InPlaceBasis::NotChecked { .. }))
                .count(),
            stopped: rows
                .iter()
                .any(|row| row.basis == InPlaceBasis::CheckStopped),
            is_fleet: snap.aggregate_meta.is_some(),
        })
    }

    /// Whole sentences for the reports, never empty: no row is not a clean
    /// result.
    pub(super) fn summary(self) -> String {
        let mut text = match (self.possible, self.is_fleet) {
            // It would read as a result the check never reached.
            (0, _) if self.stopped => String::new(),
            (0, false) => {
                "No known pattern matched. That does not prove there are no secrets.".into()
            }
            (0, true) => "Nothing is listed for the hosts where redaction did not run. That does \
                 not prove there are no secrets."
                .into(),
            (n, is_fleet) => format!(
                "{n} possible {} left in place, in {}{}",
                if n == 1 { "secret" } else { "secrets" },
                files(self.files),
                if is_fleet {
                    ", on hosts where redaction did not run."
                } else {
                    ". Nothing was replaced."
                }
            ),
        };
        if self.unchecked > 0 {
            text.push_str(&format!(" {} not checked.", files(self.unchecked)));
        }
        if self.stopped {
            text.push_str(" The check for secrets stopped early, so the list is not complete.");
        }
        text.trim_start().to_string()
    }

    /// The short form for a badge; `None` with no row.
    pub(super) fn badge(self) -> Option<String> {
        let mut groups = Vec::new();
        for (n, what) in [(self.possible, "in place"), (self.unchecked, "not checked")] {
            if n > 0 {
                groups.push(format!("{n} {what}"));
            }
        }
        if self.stopped {
            groups.push("check stopped".into());
        }
        (!groups.is_empty()).then(|| groups.join(", "))
    }

    /// What the scan's summary says after "Redaction: ".
    pub fn closing(self) -> String {
        let mut text = match self.possible {
            0 if self.stopped => "off".to_string(),
            0 => "off, no known pattern matched".into(),
            1 => "off, 1 possible secret listed in secrets-review.md".into(),
            n => format!("off, {n} possible secrets listed in secrets-review.md"),
        };
        if self.unchecked > 0 {
            text.push_str(&format!(", {} not checked", files(self.unchecked)));
        }
        if self.stopped {
            text.push_str(", check stopped early");
        }
        text
    }
}

/// `n` with its noun.
pub(super) fn files(n: usize) -> String {
    format!("{n} {}", if n == 1 { "file" } else { "files" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;
    use inspectah_core::types::nonrpm::UncheckedPayload;
    use inspectah_core::types::redaction::{DetectionMethod, RedactionState, SecretInPlace};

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

    fn row(path: &str, line: Option<i32>, basis: InPlaceBasis) -> SecretInPlace {
        SecretInPlace {
            path: path.into(),
            line,
            pattern: "password".into(),
            basis,
            detection_method: DetectionMethod::Pattern,
            confidence: None,
        }
    }

    /// Every report and the scan's summary say the same about what a raw
    /// scan left: one, several, none, only files nothing checked, or a
    /// check that stopped. None of them reads as clean, or as redacted.
    #[test]
    fn every_report_counts_what_was_left_in_place() {
        let matched = |path: &str, line| row(path, Some(line), InPlaceBasis::Matched);
        let unchecked = || {
            let why = UncheckedPayload::TooLarge;
            row("/opt/big.log", None, InPlaceBasis::NotChecked { why })
        };
        let stopped = || row("scan:every file", None, InPlaceBasis::CheckStopped);
        const NONE: &str = "No known pattern matched. That does not prove there are no secrets.";
        for (rows, summary, badge, closing) in [
            (
                vec![],
                NONE.to_string(),
                "skipped",
                "off, no known pattern matched",
            ),
            (
                vec![matched("/etc/a", 1)],
                "1 possible secret left in place, in 1 file. Nothing was replaced.".into(),
                "1 in place",
                "off, 1 possible secret listed in secrets-review.md",
            ),
            (
                vec![
                    matched("/etc/a", 1),
                    matched("etc/a", 2),
                    matched("/etc/b", 1),
                    unchecked(),
                ],
                "3 possible secrets left in place, in 2 files. Nothing was replaced. 1 file not \
                 checked."
                    .into(),
                "3 in place, 1 not checked",
                "off, 3 possible secrets listed in secrets-review.md, 1 file not checked",
            ),
            (
                vec![unchecked()],
                format!("{NONE} 1 file not checked."),
                "1 not checked",
                "off, no known pattern matched, 1 file not checked",
            ),
            (
                vec![stopped()],
                "The check for secrets stopped early, so the list is not complete.".into(),
                "check stopped",
                "off, check stopped early",
            ),
        ] {
            let mut snap = InspectionSnapshot::new();
            snap.redaction_state = Some(RedactionState::Raw);
            snap.secrets_in_place = rows;
            let counts = InPlaceCounts::of(&snap).expect("a raw scan");
            assert_eq!(counts.closing(), closing);
            let review = super::super::secrets::render_secrets_review(&snap);
            assert!(review.contains(&format!("\n> {summary}\n")), "{review}");
            let audit = super::super::audit::render_audit(&snap, &Default::default());
            assert!(
                audit.contains(&format!("\n{summary} See `secrets-review.md`")),
                "{audit}"
            );
            let html = super::super::report::render_report(&snap, &RenderContext { target: None });
            assert!(html.contains(&format!("{summary} See secrets-review.md")));
            assert!(
                html.contains(&format!(r#"<span class="badge">({badge})"#)),
                "{badge}"
            );
            let readme = super::super::readme::render_readme(&snap);
            let count = format!("| Possible secrets left in place | {} |", counts.possible);
            assert!(readme.contains(&count), "{readme}");
            for text in [&review, &readme] {
                for claim in ["placeholder", "REDACTED_", "manual handling"] {
                    assert!(!text.contains(claim), "{claim}: {text}");
                }
            }
        }
        assert_eq!(InPlaceCounts::of(&InspectionSnapshot::new()), None);
    }

    /// In a fleet with a raw host and a redacted one, what was replaced and
    /// what was left are apart, and nothing says that nothing was replaced.
    #[test]
    fn a_mixed_fleet_keeps_replaced_and_left_apart() {
        let mut snap = snapshot([1, 0, 0, 0, 0, 0]);
        snap.redaction_skipped = true;
        snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "web".into(),
            host_count: 2,
            hostnames: vec!["web-1".into(), "web-2".into()],
            merged_at: String::new(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap.secrets_in_place = vec![row("/etc/replaced-0", Some(3), InPlaceBasis::Matched)];
        let review = super::super::secrets::render_secrets_review(&snap);
        let (replaced, left) = review
            .split_once("## Left in place on at least one host scanned with `--no-redaction`")
            .expect("the heading");
        assert!(replaced.contains("## `/etc/replaced-0`") && replaced.contains("redacted inline"));
        assert!(left.contains("### `/etc/replaced-0`") && left.contains("| 3 | `password` |"));
        let audit = super::super::audit::render_audit(&snap, &Default::default());
        assert!(
            audit.contains(
                "\n1 replaced with a placeholder. 1 possible secret left in place, in 1 file, on \
                 hosts where redaction did not run. See `secrets-review.md`"
            ),
            "{audit}"
        );
        assert!(!review.contains("Nothing was replaced. "), "{review}");
    }

    /// Files with the most rows come first, then by path; a row prints its
    /// line, kind and reason.
    #[test]
    fn the_review_of_a_raw_scan_is_a_list_to_work_through() {
        let hint = SecretInPlace {
            pattern: "inspector_hint".into(),
            ..row(
                "/etc/cron.d/backup",
                None,
                InPlaceBasis::Suspected {
                    reason: "command may contain credentials (matched 'token')".into(),
                },
            )
        };
        let mut snap = InspectionSnapshot::new();
        snap.redaction_state = Some(RedactionState::Raw);
        snap.secrets_in_place = vec![
            hint,
            row(
                "/etc/yum.repos.d/vendor.repo",
                Some(7),
                InPlaceBasis::Matched,
            ),
            row("/etc/myapp/app.conf", Some(12), InPlaceBasis::Matched),
            row("/etc/myapp/app.conf", Some(8), InPlaceBasis::Matched),
        ];
        let review = super::super::secrets::render_secrets_review(&snap);
        let at = |text: &str| {
            review
                .find(text)
                .unwrap_or_else(|| panic!("{text}: {review}"))
        };
        let order = [
            "## `/etc/myapp/app.conf`",
            "| 8 | `password` | known pattern |",
            "| 12 | `password` | known pattern |",
            "## `/etc/cron.d/backup`",
            "| -- | possible credential | `command may contain credentials (matched 'token')` |",
            "## `/etc/yum.repos.d/vendor.repo`",
        ]
        .map(at);
        assert!(order.is_sorted(), "{review}");
    }
}
