//! Credentials in mount options, wherever the snapshot holds a list of
//! them: `/etc/fstab`, the mount table, a `.mount` unit and a copy of
//! `/etc/fstab`.

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::redaction::{RedactionKind, RedactionState};
use inspectah_core::types::storage::{CredentialRef, FstabEntry, MountPoint, StorageSection};
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};

/// `(options, values that must go, options that must stay)`.
const OPTIONS: &[(&str, &[&str], &[&str])] = &[
    ("password=HAZEL1", &["HAZEL1"], &["password="]),
    ("rw,pass=HAZEL1,uid=0", &["HAZEL1"], &["rw,pass=", ",uid=0"]),
    ("pass=HAZEL1,ro", &["HAZEL1"], &["pass=", ",ro"]),
    ("pass=/HAZEL1", &["HAZEL1"], &["pass="]),
    (
        "pass=HAZEL1,password2=MAPLE2,ro",
        &["HAZEL1", "MAPLE2"],
        &["pass=", ",password2=", ",ro"],
    ),
    ("rw,pass2=MAPLE2,ro", &["MAPLE2"], &["rw,pass2=", ",ro"]),
    (
        "credentials=user:HAZEL1,ro",
        &["HAZEL1"],
        &["credentials=", ",ro"],
    ),
    // A path is not the credential, and `pass` is a whole name.
    (
        "rw,credentials=/etc/HAZEL1",
        &[],
        &["rw,credentials=/etc/HAZEL1"],
    ),
    (
        "bypass=a1,nopass=b2,x.pass=c3,passno=d4",
        &[],
        &["bypass=a1,nopass=b2,x.pass=c3,passno=d4"],
    ),
    ("pass=,ro", &[], &["pass=,ro"]),
];

fn assert_redacted(what: &str, text: &str, gone: &[&str], kept: &[&str]) {
    for secret in gone {
        assert!(!text.contains(secret), "{what}: {text}");
    }
    assert_eq!(
        text.matches("REDACTED_").count(),
        gone.len(),
        "{what}: {text}"
    );
    for part in kept {
        assert!(text.contains(part), "{what}: no {part:?} in {text}");
    }
}

#[test]
fn a_credential_in_the_mount_tables_is_replaced_and_nothing_else_is() {
    for (options, gone, kept) in OPTIONS {
        let mut snapshot = InspectionSnapshot::new();
        snapshot.storage = Some(StorageSection {
            fstab_entries: vec![FstabEntry {
                device: "//srv/a".into(),
                mount_point: "/mnt/a".into(),
                fstype: "cifs".into(),
                options: (*options).into(),
                ..Default::default()
            }],
            mount_points: vec![MountPoint {
                target: "/mnt/b".into(),
                source: "//srv/b".into(),
                fstype: "cifs".into(),
                options: (*options).into(),
            }],
            ..Default::default()
        });
        redact(&mut snapshot, &RedactOptions::default());
        let storage = snapshot.storage.as_ref().unwrap();
        assert_redacted(options, &storage.fstab_entries[0].options, gone, kept);
        assert_redacted(options, &storage.mount_points[0].options, gone, kept);
        let replaced: Vec<&str> = snapshot
            .redactions
            .iter()
            .filter(|f| f.kind == RedactionKind::Inline)
            .map(|f| f.path.as_str())
            .collect();
        let want: &[&str] = if gone.is_empty() {
            &[]
        } else {
            &["/etc/fstab", "/proc/self/mountinfo"]
        };
        assert_eq!(replaced, want, "{options}");
    }
}

#[test]
fn a_credential_in_a_file_of_mount_options_is_replaced() {
    let unit = |options: &str| format!("[Mount]\nWhat=//srv/a\nWhere=/mnt/a\nOptions={options}\n");
    let drop_in = |options: &str| format!("[Mount]\nOptions = \\\n  {options}\n");
    let line = |options: &str| format!("//srv/a /mnt/a cifs {options} 0 0\n");
    type Render<'a> = &'a dyn Fn(&str) -> String;
    let files: [(&str, Render); 5] = [
        ("/etc/systemd/system/mnt-a.mount", &unit),
        ("etc/systemd/system/mnt-a.mount.rpmsave", &unit),
        ("/etc/systemd/system/mnt-a.mount.d/10-login.conf", &drop_in),
        ("/etc/fstab.rpmsave", &line),
        ("/etc/fstab.bak", &line),
    ];
    for (path, render) in files {
        for (options, gone, kept) in OPTIONS {
            let mut snapshot = with_file(path, render(options));
            redact(&mut snapshot, &RedactOptions::default());
            let content = &snapshot.config.as_ref().unwrap().files[0].content;
            let what = format!("{path}: {options}");
            assert_redacted(&what, content, gone, kept);
            assert_eq!(snapshot.redactions.len(), gone.len(), "{what}");
        }
    }
}

/// `pass=` is a mount option in those files only: elsewhere it is too
/// short a word to be a credential.
#[test]
fn pass_is_left_alone_outside_mount_options() {
    for path in ["/etc/app/app.conf", "/etc/systemd/system/a.service"] {
        let content = "opts = rw,pass=2,credentials=x\npass=3\n";
        let mut snapshot = with_file(path, content.into());
        redact(&mut snapshot, &RedactOptions::default());
        assert_eq!(snapshot.config.unwrap().files[0].content, content, "{path}");
        assert_eq!(snapshot.redactions, [], "{path}");
    }
}

fn with_file(path: &str, content: String) -> InspectionSnapshot {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        files: vec![ConfigFileEntry {
            path: path.into(),
            content,
            ..Default::default()
        }],
        withheld: Vec::new(),
    });
    snapshot
}

/// An fstab line has one finding that says what happened: a replaced
/// password is done with, and a credentials file is there to check. The
/// mount table, which repeats the line, does not repeat the file.
#[test]
fn an_fstab_line_has_one_finding_with_its_outcome() {
    use RedactionKind::{Flagged, Inline};
    let cases = [
        ("password=HAZEL1,uid=0", vec![Inline], false),
        ("credentials=user:HAZEL1", vec![Inline], false),
        ("credentials=/etc/cifs-a,uid=0", vec![Flagged], true),
        ("rw,uid=0", vec![], false),
    ];
    for (options, want, to_check) in cases {
        let mut snapshot = InspectionSnapshot::new();
        let is_file = options.contains("=/etc/cifs-a");
        snapshot.storage = Some(StorageSection {
            fstab_entries: vec![FstabEntry {
                device: "//srv/a".into(),
                mount_point: "/mnt/a".into(),
                fstype: "cifs".into(),
                options: options.into(),
                ..Default::default()
            }],
            credential_refs: is_file
                .then(|| CredentialRef {
                    mount_point: "/mnt/a".into(),
                    credential_path: "/etc/cifs-a".into(),
                    source: "fstab".into(),
                })
                .into_iter()
                .collect(),
            mount_points: is_file
                .then(|| MountPoint {
                    target: "/mnt/a".into(),
                    source: "//srv/a".into(),
                    fstype: "cifs".into(),
                    options: options.into(),
                })
                .into_iter()
                .collect(),
            ..Default::default()
        });
        redact(&mut snapshot, &RedactOptions::default());
        let kinds: Vec<_> = snapshot.redactions.iter().map(|f| f.kind.clone()).collect();
        assert_eq!(kinds, want, "{options}");
        let state = snapshot.redaction_state.as_ref();
        assert_eq!(
            matches!(state, Some(RedactionState::PartiallyRedacted { .. })),
            to_check,
            "{options}: {state:?}"
        );
    }
}
