//! What an export says about secrets its scan kept on purpose: the banner
//! at the top of the README, both audit reports and the secrets review,
//! and the `-UNREDACTED` marker in an export's name.
//!
//! Every renderer takes its banner from here, so the scan, the aggregate
//! and refine's export of either say the same thing.

use std::path::Path;

use inspectah_core::snapshot::InspectionSnapshot;

/// The word that marks an unredacted export's name.
const UNREDACTED: &str = "UNREDACTED";

/// One banner: a label, then a sentence naming one scan flag. Its parts
/// are kept apart so Markdown and HTML each set the flag as code.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SensitivityBanner {
    label: &'static str,
    before_flag: &'static str,
    flag: &'static str,
    after_flag: String,
}

/// The banners `snap`'s export carries: one when a scan in it ran with
/// `--no-redaction`, one when a scan kept something with `--preserve`.
///
/// The second reads the three `preserved_*` flags and not
/// `sensitive_snapshot`, which refine also sets for a new password.
pub fn sensitivity_banners(snap: &InspectionSnapshot) -> Vec<SensitivityBanner> {
    let is_fleet = snap.aggregate_meta.is_some();
    let mut banners = Vec::new();
    if snap.is_unredacted() {
        banners.push(SensitivityBanner {
            label: "UNREDACTED:",
            before_flag: if is_fleet {
                "at least one host in this fleet was scanned with "
            } else {
                "this scan ran with "
            },
            flag: "--no-redaction",
            after_flag: ", so this export can contain passwords, tokens and other secrets in \
                         plain text. Do not attach it to a ticket or share it."
                .into(),
        });
    }
    let kept: Vec<&str> = [
        (snap.preserved_credentials, "password hashes"),
        (snap.preserved_ssh_keys, "SSH keys"),
        (
            snap.preserved_subscription,
            "subscription certificates with their private keys",
        ),
    ]
    .into_iter()
    .filter_map(|(kept, kind)| kept.then_some(kind))
    .collect();
    if let Some((last, rest)) = kept.split_last() {
        let kinds = if rest.is_empty() {
            (*last).to_string()
        } else {
            format!("{} and {last}", rest.join(", "))
        };
        let (before_flag, after_flag) = if is_fleet {
            (
                "at least one host in this fleet was scanned with ",
                format!(", so this export can contain {kinds}."),
            )
        } else {
            (
                "this export comes from a scan run with ",
                format!(", and can contain that scan's {kinds}."),
            )
        };
        banners.push(SensitivityBanner {
            label: "Sensitive:",
            before_flag,
            flag: "--preserve",
            after_flag,
        });
    }
    banners
}

/// The banners as Markdown lines, each a quote with a blank line after it;
/// none for a snapshot that kept nothing.
pub fn banner_markdown(snap: &InspectionSnapshot) -> Vec<String> {
    sensitivity_banners(snap)
        .into_iter()
        .flat_map(|b| {
            [
                format!(
                    "> **{}** {}`{}`{}",
                    b.label, b.before_flag, b.flag, b.after_flag
                ),
                String::new(),
            ]
        })
        .collect()
}

/// What a list of redactions says when redaction was skipped, so a count
/// of zero does not read as a clean result; `None` when it ran.
pub fn redaction_skipped_note(snap: &InspectionSnapshot) -> Option<&'static str> {
    snap.is_unredacted().then(|| {
        if snap.aggregate_meta.is_some() {
            "Redaction did not run on at least one host in this fleet."
        } else {
            "Redaction did not run."
        }
    })
}

/// `stem`, an export's file name without `.tar.gz` and its top directory,
/// with `-UNREDACTED` added when `snap` is unredacted.
pub fn export_stem(stem: String, snap: &InspectionSnapshot) -> String {
    if snap.is_unredacted() {
        format!("{stem}-{UNREDACTED}")
    } else {
        stem
    }
}

/// The terminal line for an unredacted export written to a file whose
/// name, given with `-o`, does not say so.
pub fn unmarked_name_line(snap: &InspectionSnapshot, tarball: &Path) -> Option<&'static str> {
    let marked = tarball
        .file_name()
        .is_some_and(|name| name.to_string_lossy().contains(UNREDACTED));
    (snap.is_unredacted() && !marked)
        .then_some("   File name: not marked UNREDACTED, because -o named the file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_core::types::aggregate::AggregateSnapshotMeta;
    use inspectah_core::types::redaction::{
        DetectionMethod, RedactionFinding, RedactionKind, RedactionState,
    };

    const RAW: &str = "> **UNREDACTED:** this scan ran with `--no-redaction`, so this export can \
         contain passwords, tokens and other secrets in plain text. Do not attach it to a ticket \
         or share it.";

    fn preserving(credentials: bool, ssh_keys: bool, subscription: bool) -> InspectionSnapshot {
        let mut snap = InspectionSnapshot::new();
        snap.sensitive_snapshot = credentials || ssh_keys || subscription;
        snap.preserved_credentials = credentials;
        snap.preserved_ssh_keys = ssh_keys;
        snap.preserved_subscription = subscription;
        snap
    }

    fn raw(mut snap: InspectionSnapshot) -> InspectionSnapshot {
        snap.sensitive_snapshot = true;
        snap.redaction_state = Some(RedactionState::Raw);
        snap
    }

    fn fleet(mut snap: InspectionSnapshot) -> InspectionSnapshot {
        snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "web".into(),
            host_count: 2,
            hostnames: vec!["web-1".into(), "web-2".into()],
            merged_at: String::new(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        snap
    }

    /// A fleet with a raw host, as a merge records it.
    fn raw_fleet(snap: InspectionSnapshot) -> InspectionSnapshot {
        let mut snap = fleet(snap);
        snap.redaction_skipped = true;
        snap
    }

    fn finding() -> RedactionFinding {
        RedactionFinding {
            path: "/etc/app.conf".into(),
            source: "pattern".into(),
            kind: RedactionKind::Inline,
            pattern: "password".into(),
            remediation: "value-removed".into(),
            line: Some(1),
            replacement: None,
            detection_method: DetectionMethod::Pattern,
            confidence: None,
            finding_kind: None,
        }
    }

    /// Each kind alone and combined, with no user or key in the snapshot:
    /// the flags decide, as `--preserve` on a host with no keys leaves them.
    #[test]
    fn the_preserve_banner_names_only_what_was_kept() {
        for (kept, kinds) in [
            ((true, false, false), "password hashes"),
            ((false, true, false), "SSH keys"),
            (
                (false, false, true),
                "subscription certificates with their private keys",
            ),
            ((true, true, false), "password hashes and SSH keys"),
            (
                (true, true, true),
                "password hashes, SSH keys and subscription certificates with their private keys",
            ),
        ] {
            let snap = preserving(kept.0, kept.1, kept.2);
            assert_eq!(
                banner_markdown(&snap),
                [
                    format!(
                        "> **Sensitive:** this export comes from a scan run with `--preserve`, \
                         and can contain that scan's {kinds}."
                    ),
                    String::new()
                ]
            );
            assert_eq!(export_stem("web".into(), &snap), "web");
            assert_eq!(
                banner_markdown(&fleet(snap))[0],
                format!(
                    "> **Sensitive:** at least one host in this fleet was scanned with \
                     `--preserve`, so this export can contain {kinds}."
                )
            );
        }
    }

    /// The banner opens all four artifacts, before any other statement; both
    /// flags give both banners, and a default scan, or one made sensitive by
    /// a password set in refine, gives none.
    #[test]
    fn every_report_opens_with_the_banner() {
        let mut new_password = InspectionSnapshot::new();
        new_password.sensitive_snapshot = true;
        for (snap, banners) in [
            (raw(InspectionSnapshot::new()), 1),
            (raw(preserving(true, false, false)), 2),
            (preserving(false, false, true), 1),
            (InspectionSnapshot::new(), 0),
            (new_password, 0),
        ] {
            let lines = banner_markdown(&snap);
            assert_eq!(lines.len(), banners * 2);
            let dir = tempfile::tempdir().unwrap();
            super::super::render_all(&snap, &RenderContext { target: None }, dir.path()).unwrap();
            let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
            for name in ["README.md", "audit-report.md", "secrets-review.md"] {
                let text = read(name);
                let quotes: Vec<&str> = text.lines().skip(2).take(banners * 2).collect();
                assert_eq!(quotes, lines, "{name}");
                assert_eq!(
                    text.matches("UNREDACTED:").count(),
                    usize::from(snap.is_unredacted()),
                    "{name}"
                );
            }
            let html = read("audit-report.html");
            assert_eq!(
                html.matches(r#"<div class="completeness-banner">"#).count(),
                usize::from(banners > 0)
            );
            for b in sensitivity_banners(&snap) {
                let banner = html.find(b.label).expect("the label");
                assert!(banner < html.find("<main>").unwrap());
                assert!(html.contains(&format!("<code>{}</code>", b.flag)));
            }
        }
        assert_eq!(banner_markdown(&raw(InspectionSnapshot::new()))[0], RAW);
    }

    /// No count of zero redactions stands alone where redaction was off.
    #[test]
    fn a_raw_export_says_redaction_did_not_run() {
        let mut raw_subscription = raw(preserving(false, false, true));
        for snap in [raw(InspectionSnapshot::new()), raw_subscription.clone()] {
            let review = super::super::secrets::render_secrets_review(&snap);
            assert!(review.contains("Redaction did not run."), "{review}");
            assert!(!review.contains("0 redacted"), "{review}");
            let html = super::super::report::render_report(&snap, &RenderContext { target: None });
            assert!(html.contains("Redaction did not run."));
            assert!(!html.contains("0 item(s) redacted"));
        }
        raw_subscription.redaction_state = None;
        assert!(
            !super::super::secrets::render_secrets_review(&raw_subscription)
                .contains("did not run")
        );
    }

    const NO_REDACTIONS: &str = "No redactions recorded.";

    #[test]
    fn a_raw_secrets_review_does_not_say_no_redactions() {
        let review = super::super::secrets::render_secrets_review;
        for snap in [
            raw(InspectionSnapshot::new()),
            raw_fleet(InspectionSnapshot::new()),
        ] {
            let text = review(&snap);
            assert!(!text.contains(NO_REDACTIONS), "{text}");
            assert!(text.contains("Redaction did not run"), "{text}");
        }
        assert_eq!(
            review(&InspectionSnapshot::new()),
            format!("# Secrets Review\n\n{NO_REDACTIONS}\n")
        );
    }

    /// The card, the contents entry, the group and the section badge are
    /// what shows before a section is opened. None says 0 where redaction
    /// was off, and each but the group takes the report's warning state.
    #[test]
    fn a_raw_html_report_does_not_count_zero_redactions() {
        let mut with_finding = InspectionSnapshot::new();
        with_finding.redactions = vec![finding()];
        const WARNING: (&str, &str, &str, &str) = (
            "text-degraded",
            " badge-degraded",
            " report-section--degraded",
            r#" <span class="badge-degraded">unredacted</span>"#,
        );
        const NORMAL: (&str, &str, &str, &str) = ("", "", "", "");
        for (snap, count, items, (card, toc, section, label)) in [
            (InspectionSnapshot::new(), "0", " items", NORMAL),
            (with_finding.clone(), "1", " items", NORMAL),
            (raw(InspectionSnapshot::new()), "skipped", "", WARNING),
            (raw(with_finding.clone()), "1", " items", WARNING),
            (raw_fleet(InspectionSnapshot::new()), "skipped", "", WARNING),
            (raw_fleet(with_finding), "1", " items", WARNING),
        ] {
            let html = super::super::report::render_report(&snap, &RenderContext { target: None });
            let html = html.split_whitespace().collect::<Vec<_>>().join(" ");
            for part in [
                format!(
                    r##"<dt><a href="#redactions">Redactions</a></dt> <dd class="{card}"> {count} </dd>"##
                ),
                format!(
                    r##"<a href="#redactions"> Redactions <span class="badge{toc}">{count}</span> </a>"##
                ),
                format!(
                    r#"<span class="section-group__label">Secrets &amp; Subscription</span> <span class="badge">{count}</span> </button> <span class="section-group__collapsed-summary" hidden> [{count}{items}] </span>"#
                ),
                format!(
                    r#"<div class="report-section{section}"> <details id="redactions"> <summary> Redactions <span class="badge">({count})</span>{label} </summary>"#
                ),
            ] {
                assert!(html.contains(&part), "missing {part}");
            }
        }
    }

    #[test]
    fn only_an_unmarked_raw_name_is_reported() {
        let snap = raw(InspectionSnapshot::new());
        assert!(unmarked_name_line(&snap, Path::new("out/scan.tar.gz")).is_some());
        assert!(unmarked_name_line(&snap, Path::new("UNREDACTED/scan.tar.gz")).is_some());
        assert!(unmarked_name_line(&snap, Path::new("scan-UNREDACTED.tar.gz")).is_none());
        let clean = InspectionSnapshot::new();
        assert!(unmarked_name_line(&clean, Path::new("scan.tar.gz")).is_none());
    }
}
