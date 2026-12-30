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

use std::cell::Cell;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::nonrpm::{FileType, UncheckedPayload};
use inspectah_core::types::redaction::{
    Confidence, DetectionMethod, InPlaceBasis, RedactionFinding, RedactionKind, RedactionState,
    SecretInPlace,
};

use super::engine::{RedactOptions, SHADOW_PATH, redact, redact_payload, screen_link_target};

/// The path of the row that says the check of the whole snapshot stopped:
/// a label, as `container:web` is, because it is about no one file.
pub(crate) const WHOLE_SCAN: &str = "scan:every file";

/// The possible secrets `snapshot` holds, as [`redact`] finds them.
///
/// `redact` works on a copy, which is dropped: it writes no file and prints
/// nothing. Should it panic, the result is one
/// [`InPlaceBasis::CheckStopped`] row, never an empty list, and the scan
/// goes on.
pub fn secrets_in_place(snapshot: &InspectionSnapshot) -> Vec<SecretInPlace> {
    in_place_after(snapshot, |copy| redact(copy, &RedactOptions::default()))
}

/// [`secrets_in_place`] with `pass` as the redaction.
fn in_place_after(
    snapshot: &InspectionSnapshot,
    pass: impl FnOnce(&mut InspectionSnapshot),
) -> Vec<SecretInPlace> {
    let mut rows = Vec::new();
    let found = checked(|| {
        let mut copy = snapshot.clone();
        pass(&mut copy);
        in_place(
            copy.redactions
                .into_iter()
                // The scan keeps a hash of `/etc/shadow` only when asked to,
                // but its hint is there either way.
                .filter(|f| {
                    snapshot.preserved_credentials
                        || f.source != "inspector_hint"
                        || f.path != SHADOW_PATH
                }),
        )
    });
    add_in_place(
        &mut rows,
        found.unwrap_or_else(|| vec![stopped(WHOLE_SCAN)]),
    );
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
    checked(|| in_place(screen_link_target(path, target).map(|(_, finding)| finding)))
        .unwrap_or_else(|| vec![stopped(path)])
}

/// The rows for `text`, which the export ships as the unmanaged file at
/// `path`.
pub(crate) fn payload_in_place(path: &str, text: &str) -> Vec<SecretInPlace> {
    checked(|| in_place(redact_payload(text, path).into_iter().flat_map(|(_, f)| f)))
        .unwrap_or_else(|| vec![stopped(path)])
}

/// The row for an unmanaged file the export ships and nothing checked.
pub(crate) fn unchecked_in_place(path: &str, why: UncheckedPayload) -> SecretInPlace {
    SecretInPlace {
        basis: InPlaceBasis::NotChecked { why },
        ..stopped(path)
    }
}

/// Add `rows` to `list`, one for each file, line, pattern and basis: a file
/// that two sections hold is read twice.
pub(crate) fn add_in_place(list: &mut Vec<SecretInPlace>, rows: Vec<SecretInPlace>) {
    // Some sections keep a path without its leading `/`.
    let key = |row: &SecretInPlace| SecretInPlace {
        path: row.path.trim_start_matches('/').to_owned(),
        ..row.clone()
    };
    let mut listed: HashSet<SecretInPlace> = list.iter().map(key).collect();
    list.extend(rows.into_iter().filter(|row| listed.insert(key(row))));
}

/// The row for `path` when its check stopped.
fn stopped(path: &str) -> SecretInPlace {
    SecretInPlace {
        path: checked(|| masked(path.to_owned())).unwrap_or_else(|| WHOLE_SCAN.to_owned()),
        line: None,
        pattern: "unchecked_payload".into(),
        basis: InPlaceBasis::CheckStopped,
        detection_method: DetectionMethod::PathBased,
        confidence: None,
    }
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
                path: masked(finding.path),
                line: finding.line,
                pattern: finding.pattern,
                basis,
                detection_method: finding.detection_method,
                confidence: finding.confidence,
            })
        })
        .collect()
}

/// `text`, a path or a reason, with any credential in it masked: a
/// directory can be named `token=...`, and the reports print both.
fn masked(text: String) -> String {
    redact_payload(&text, "").map_or(text, |(masked, _)| masked)
}

thread_local! {
    /// Whether this thread is in [`checked`].
    static CHECKING: Cell<bool> = const { Cell::new(false) };
}

/// What `check` returns, or `None` when it panics. The panic's message can
/// quote the text being read, so it is not printed.
fn checked<T>(check: impl FnOnce() -> T) -> Option<T> {
    static QUIET_HOOK: Once = Once::new();
    QUIET_HOOK.call_once(|| {
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !CHECKING.get() {
                print(info);
            }
        }));
    });
    CHECKING.set(true);
    let result = catch_unwind(AssertUnwindSafe(check)).ok();
    CHECKING.set(false);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use inspectah_core::types::redaction::RedactionHint;

    /// A pass that panics gives one row that says so, not an empty list,
    /// and what it panicked about is in no row.
    #[test]
    fn a_stopped_check_does_not_read_as_nothing_found() {
        let rows = in_place_after(&InspectionSnapshot::new(), |_| panic!("hunter2"));
        assert_eq!(rows, [stopped(WHOLE_SCAN)]);
        assert_eq!(rows[0].basis, InPlaceBasis::CheckStopped);
        assert_eq!(rows[0].path, WHOLE_SCAN, "the label holds no credential");
        assert!(!CHECKING.get(), "a later panic prints its message");
    }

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
            ..stopped(path)
        };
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
