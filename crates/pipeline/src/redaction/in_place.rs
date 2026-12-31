//! What a scan with `--no-redaction` leaves in place: the findings
//! redaction would have made, listed without changing what they are about.
//!
//! [`secrets_in_place`] redacts a copy of the snapshot and keeps only the
//! findings, so a raw scan lists what a redacted scan of the same host
//! reports. The unmanaged files are read after that pass, by
//! [`list_link_targets`] and [`payload_in_place`]. The rows go to
//! `secrets_in_place` and never to `redactions`, whose readers take a
//! finding for a value that is gone; nothing here settles
//! `redaction_state`, which stays `Raw`.

use std::collections::HashSet;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::nonrpm::{FileType, UncheckedPayload};
use inspectah_core::types::redaction::{
    Confidence, DetectionMethod, InPlaceBasis, RedactionFinding, RedactionKind, RedactionState,
    SecretInPlace,
};

use super::engine::{RedactOptions, SHADOW_PATH, redact, redact_payload, screen_link_target};
use crate::render::secrets::group_key;

/// The possible secrets `snapshot` holds, as [`redact`] finds them.
///
/// `redact` works on a copy, which is dropped: it writes no file and prints
/// nothing.
pub fn secrets_in_place(snapshot: &InspectionSnapshot) -> Vec<SecretInPlace> {
    let mut copy = snapshot.clone();
    redact(&mut copy, &RedactOptions::default());
    // The scan keeps a hash of `/etc/shadow` only when asked to, but its
    // hint is there either way.
    let findings = copy.redactions.into_iter().filter(|f| {
        snapshot.preserved_credentials || f.source != "inspector_hint" || f.path != SHADOW_PATH
    });
    let mut rows = Vec::new();
    add_in_place(&mut rows, in_place(findings));
    rows
}

/// List the unmanaged links of a raw `snapshot` whose recorded target holds
/// a credential; the target stays. Links are read after redaction, as in
/// [`redact_unmanaged_link_targets`](super::engine::redact_unmanaged_link_targets),
/// which does nothing on a raw snapshot as this does on any other.
pub fn list_link_targets(snapshot: &mut InspectionSnapshot) {
    if snapshot.redaction_state != Some(RedactionState::Raw) {
        return;
    }
    let links = snapshot.unmanaged_files.iter().flat_map(|s| &s.items);
    let rows = links
        .filter(|item| item.file_type == FileType::Symlink)
        .flat_map(|item| link_in_place(&item.path, &item.link_target))
        .collect();
    add_in_place(&mut snapshot.secrets_in_place, rows);
}

/// The row for the unmanaged link at `path`, if `target` holds a credential.
pub(crate) fn link_in_place(path: &str, target: &str) -> Vec<SecretInPlace> {
    in_place(screen_link_target(path, target).map(|(_, finding)| finding))
}

/// The rows for `text`, which the export ships as the unmanaged file at
/// `path`.
pub(crate) fn payload_in_place(path: &str, text: &str) -> Vec<SecretInPlace> {
    in_place(redact_payload(text, path).into_iter().flat_map(|(_, f)| f))
}

/// The row for an unmanaged file the export ships and nothing checked.
pub(crate) fn unchecked_in_place(path: &str, why: UncheckedPayload) -> SecretInPlace {
    SecretInPlace {
        path: row_path(path.to_owned()),
        line: None,
        pattern: "unchecked_payload".into(),
        basis: InPlaceBasis::NotChecked { why },
        detection_method: DetectionMethod::PathBased,
        confidence: None,
    }
}

/// Add `rows` to `list`, one for each file, line, pattern and basis: a file
/// that two sections hold is read twice.
pub(crate) fn add_in_place(list: &mut Vec<SecretInPlace>, rows: Vec<SecretInPlace>) {
    let mut listed: HashSet<SecretInPlace> = list.iter().cloned().collect();
    list.extend(rows.into_iter().filter(|row| listed.insert(row.clone())));
}

/// `findings` as rows. A hint that redaction resolved is left out: the
/// value it is about has a finding of its own.
fn in_place(findings: impl IntoIterator<Item = RedactionFinding>) -> Vec<SecretInPlace> {
    findings
        .into_iter()
        .filter_map(|finding| {
            let basis = match finding.kind {
                RedactionKind::Inline
                | RedactionKind::Removed
                | RedactionKind::Excluded
                | RedactionKind::Kept => InPlaceBasis::Matched,
                RedactionKind::Flagged if finding.confidence == Some(Confidence::High) => {
                    return None;
                }
                RedactionKind::Flagged => InPlaceBasis::Suspected {
                    reason: masked(finding.remediation),
                },
            };
            Some(SecretInPlace {
                path: row_path(finding.path),
                line: finding.line,
                pattern: finding.pattern,
                basis,
                detection_method: finding.detection_method,
                confidence: finding.confidence,
            })
        })
        .collect()
}

/// The path of a row: masked, then spelled as the review groups it, since
/// some sections keep a path without its leading `/`. Masking comes first
/// because the spelling joins the `//` a URL credential is found by.
pub(crate) fn row_path(path: String) -> String {
    group_key(&masked(path))
}

/// `text`, a path or a reason, with any credential in it masked: a
/// directory can be named `token=...`, and the reports print both.
fn masked(text: String) -> String {
    redact_payload(&text, "").map_or(text, |(masked, _)| masked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::redaction::RedactionHint;

    /// The scan stores a hash of `/etc/shadow` only with `--preserve`, so
    /// without it the hint names a value the export does not hold.
    #[test]
    fn a_shadow_hint_is_listed_only_when_the_hash_was_kept() {
        for kept in [false, true] {
            let mut snap = InspectionSnapshot::new();
            snap.preserved_credentials = kept;
            snap.redaction_hints = vec![RedactionHint {
                path: SHADOW_PATH.into(),
                reason: "shadow entry for user 'alice' contains password hash".into(),
                confidence: None,
            }];
            let rows = secrets_in_place(&snap);
            assert_eq!(rows.len(), usize::from(kept), "{rows:?}");
        }
    }

    /// A row has a path and a reason, and neither can carry a credential.
    /// Ordinary ones, a hint's fixed words included, come back as they are.
    #[test]
    fn a_credential_in_a_path_or_a_reason_is_masked() {
        for (text, secret) in [
            ("/opt/app/token=canary-0-canary/run.conf", "canary-0"),
            ("/srv/https:/x", ""),
            ("/opt/ghp_abcdefghijklmnopqrstuvwxyz0123456789", "ghp_abc"),
            ("file https://u:canary-1@h.example/x", "canary-1"),
        ] {
            let out = masked(text.to_owned());
            assert!(secret.is_empty() || !out.contains(secret), "{out}");
        }
        for text in [
            "/etc/pam.d/password-auth",
            "/etc/systemd/system/token@web:1.service",
            "/proc/cmdline",
            "container:web",
            "flatpak-remote:corp",
            "sudo rules: /etc/sudoers and /etc/sudoers.d",
            "command may contain credentials (matched 'token')",
            "environment variable DB_PASSWORD may contain a secret",
            "kernel cmdline contains sensitive parameter: rd.luks.key",
            "User 'token': empty password field. Set a password or lock account",
            "Mount point '/mnt': references credential file '/etc/cifs-creds'. Ensure it is not \
             included in snapshot",
        ] {
            assert_eq!(masked(text.to_owned()), text);
        }
    }

    /// A file two sections hold is listed once, however each spells its
    /// path; another line or another reason is another row.
    #[test]
    fn a_row_is_listed_once() {
        let row = |path: &str, line, reason: &str| SecretInPlace {
            line,
            basis: InPlaceBasis::Suspected {
                reason: reason.into(),
            },
            ..unchecked_in_place(path, UncheckedPayload::NotUtf8)
        };
        for (path, spelled) in [
            ("etc/a", "/etc/a"),
            ("/etc//./a", "/etc/a"),
            ("container:web", "container:web"),
            ("dnf versionlock list", "dnf versionlock list"),
            (
                "https://u:canary-2@h.example/x",
                "https://[REDACTED]:[REDACTED]@h.example/x",
            ),
        ] {
            assert_eq!(row(path, None, "x").path, spelled);
        }
        let mut list = vec![row("/etc/a", Some(1), "x")];
        add_in_place(
            &mut list,
            vec![
                row("etc/a", Some(1), "x"),
                row("/etc/a", Some(2), "x"),
                row("/etc/a", Some(2), "x"),
                row("/etc/a", Some(1), "y"),
            ],
        );
        let rows = [("x", 1), ("x", 2), ("y", 1)].map(|(r, n)| row("/etc/a", Some(n), r));
        assert_eq!(list, rows);
    }
}
