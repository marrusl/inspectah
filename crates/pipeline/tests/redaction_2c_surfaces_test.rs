//! Redaction coverage tests for Slice 2c inspector surfaces.
//!
//! Tests planted secrets in config file content, .env file content, cron/at
//! commands, timer ExecStart, audit rules, PAM configs, and git remote URLs.
//! Includes both detection proofs (individual surface) and absence proofs
//! (secrets must not survive into any output artifact).
use inspectah_core::types::Disposition;
use inspectah_core::types::verified_upload::VerifiedUploads;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
use inspectah_core::types::nonrpm::{NonRpmItem, NonRpmSoftwareSection};
use inspectah_core::types::scheduled::{
    AtJob, GeneratedTimerUnit, ScheduledTaskSection, SystemdTimer,
};
use inspectah_pipeline::redaction::engine::{RedactOptions, redact};

// ===================================================================
// Detection proofs — each surface produces a finding when planted
// ===================================================================

// ---------------------------------------------------------------------------
// Test 1: Config file content with password=
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_config_content_password() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/myapp/db.conf".into(),
            content: "host=localhost\npassword=cfg_secret_42\nport=5432\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
    });

    redact(&mut snapshot, &RedactOptions::default());

    let config = snapshot.config.as_ref().unwrap();
    assert!(
        !config.files[0].content.contains("cfg_secret_42"),
        "password value must be redacted from config content, got: {}",
        config.files[0].content
    );
    assert!(
        config.files[0].content.contains("REDACTED_"),
        "config content must contain redaction token, got: {}",
        config.files[0].content
    );
    assert!(
        !snapshot.redactions.is_empty(),
        "redactions must contain findings from config file"
    );
}

// ---------------------------------------------------------------------------
// Test 2: Config file content with api_key= (AWS-style)
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_config_content_api_key() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![ConfigFileEntry {
            path: "/etc/myapp/cloud.conf".into(),
            content: "region=us-east-1\napi_key=AKIAIOSFODNN7EXAMPLE\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
    });

    redact(&mut snapshot, &RedactOptions::default());

    let config = snapshot.config.as_ref().unwrap();
    assert!(
        !config.files[0].content.contains("AKIAIOSFODNN7EXAMPLE"),
        "api_key value must be redacted from config content, got: {}",
        config.files[0].content
    );
    assert!(
        !snapshot.redactions.is_empty(),
        "redactions must contain findings from api_key config"
    );
}

// ---------------------------------------------------------------------------
// Test 3: .env file with DATABASE_URL containing credentials
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_env_file_database_url() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.non_rpm_software = Some(NonRpmSoftwareSection {
        env_files: vec![ConfigFileEntry {
            path: "/opt/myapp/.env".into(),
            content: "NODE_ENV=production\nDATABASE_URL=postgres://appuser:env_secret_99@db.internal:5432/mydb\nPORT=3000\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    let nrs = snapshot.non_rpm_software.as_ref().unwrap();
    assert!(
        !nrs.env_files[0].content.contains("env_secret_99"),
        "database URL password must be redacted from .env content, got: {}",
        nrs.env_files[0].content
    );
    assert!(
        !snapshot.redactions.is_empty(),
        "redactions must contain findings from .env file"
    );
}

// ---------------------------------------------------------------------------
// Test 4: Cron command with --password= flag
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_cron_command_password() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.scheduled_tasks = Some(ScheduledTaskSection {
        generated_timer_units: vec![GeneratedTimerUnit {
            name: "backup.timer".into(),
            command: "/usr/bin/backup --host=db.local --password=cron_secret_88".into(),
            source_path: "/etc/cron.d/backup".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    let sched = snapshot.scheduled_tasks.as_ref().unwrap();
    assert!(
        !sched.generated_timer_units[0]
            .command
            .contains("cron_secret_88"),
        "password in cron command must be redacted, got: {}",
        sched.generated_timer_units[0].command
    );
    assert!(
        !snapshot.redactions.is_empty(),
        "redactions must contain findings from cron command"
    );
}

// ---------------------------------------------------------------------------
// Test 5: Timer ExecStart with --token= flag
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_timer_execstart_token() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.scheduled_tasks = Some(ScheduledTaskSection {
        systemd_timers: vec![SystemdTimer {
            name: "deploy.timer".into(),
            exec_start: "/usr/local/bin/deploy --token=timer_secret_77 --env=prod".into(),
            source: "local".into(),
            path: "/etc/systemd/system/deploy.timer".into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    let sched = snapshot.scheduled_tasks.as_ref().unwrap();
    assert!(
        !sched.systemd_timers[0]
            .exec_start
            .contains("timer_secret_77"),
        "token in timer ExecStart must be redacted, got: {}",
        sched.systemd_timers[0].exec_start
    );
    assert!(
        !snapshot.redactions.is_empty(),
        "redactions must contain findings from timer ExecStart"
    );
}

// ---------------------------------------------------------------------------
// Test 6: Git remote URL with embedded credentials
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_git_url_credentials() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            path: "/opt/myapp".into(),
            name: "myapp".into(),
            method: "git repo".into(),
            git_remote: "https://deploy:git_secret_66@github.com/corp/myapp.git".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    let nrs = snapshot.non_rpm_software.as_ref().unwrap();
    assert!(
        !nrs.items[0].git_remote.contains("git_secret_66"),
        "credentials in git URL must be redacted, got: {}",
        nrs.items[0].git_remote
    );
    assert!(
        !snapshot.redactions.is_empty(),
        "redactions must contain findings from git remote URL"
    );
}

// ===================================================================
// Leak regression tests — service_content blobs and username-only tokens
// ===================================================================

// ---------------------------------------------------------------------------
// Test: service_content blob in GeneratedTimerUnit leaks secrets into snapshot
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_service_content_leak() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.scheduled_tasks = Some(ScheduledTaskSection {
        generated_timer_units: vec![GeneratedTimerUnit {
            name: "cron-backup".into(),
            service_content: "[Unit]\nDescription=Backup job\n\n[Service]\nType=oneshot\nExecStart=/usr/bin/app --token=svc_secret_42\n".into(),
            command: "/usr/bin/app --token=svc_secret_42".into(),
            source_path: "/etc/cron.d/backup".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    // The raw service_content must not contain the secret
    let sched = snapshot.scheduled_tasks.as_ref().unwrap();
    assert!(
        !sched.generated_timer_units[0]
            .service_content
            .contains("svc_secret_42"),
        "secret in service_content must be redacted, got: {}",
        sched.generated_timer_units[0].service_content
    );
    assert!(
        sched.generated_timer_units[0]
            .service_content
            .contains("REDACTED_"),
        "service_content must contain redaction token"
    );

    // Secret must not survive in snapshot JSON
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(
        !json.contains("svc_secret_42"),
        "secret must not appear anywhere in snapshot JSON"
    );
}

// ---------------------------------------------------------------------------
// Test: service_content blob leaks secrets into materialized .service files
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_service_content_materialized() {
    use inspectah_pipeline::render::configtree::write_config_tree;
    use std::fs;

    let mut snapshot = InspectionSnapshot::new();
    snapshot.scheduled_tasks = Some(ScheduledTaskSection {
        generated_timer_units: vec![GeneratedTimerUnit {
            name: "cron-deploy".into(),
            service_content: "[Unit]\nDescription=Deploy\n\n[Service]\nType=oneshot\nExecStart=/usr/bin/deploy --password=mat_secret_73\n".into(),
            timer_content: "[Unit]\nDescription=Deploy timer\n\n[Timer]\nOnCalendar=daily\n".into(),
            command: "/usr/bin/deploy --password=mat_secret_73".into(),
            source_path: "/etc/cron.d/deploy".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    let dir = tempfile::TempDir::new().unwrap();
    write_config_tree(&snapshot, dir.path(), &VerifiedUploads::new()).unwrap();

    // Walk ALL files and assert the secret doesn't survive
    fn check_dir_recursive(path: &std::path::Path, secret: &str) {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    check_dir_recursive(&p, secret);
                } else if p.is_file() {
                    let content = fs::read_to_string(&p).unwrap_or_default();
                    assert!(
                        !content.contains(secret),
                        "secret '{}' must not appear in materialized file {:?}",
                        secret,
                        p
                    );
                }
            }
        }
    }

    check_dir_recursive(dir.path(), "mat_secret_73");
}

// ---------------------------------------------------------------------------
// Test: username-only GitHub token in git remote URL
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_username_only_git_token() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            path: "/opt/myapp".into(),
            name: "myapp".into(),
            method: "git repo".into(),
            git_remote:
                "https://ghp_tokenABC123456789012345678901234567890@github.com/corp/myapp.git"
                    .into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    let nrs = snapshot.non_rpm_software.as_ref().unwrap();
    assert!(
        !nrs.items[0]
            .git_remote
            .contains("ghp_tokenABC123456789012345678901234567890"),
        "GitHub PAT must be masked in git remote URL, got: {}",
        nrs.items[0].git_remote
    );
    assert!(
        nrs.items[0].git_remote.contains("[REDACTED]"),
        "masked URL must contain [REDACTED], got: {}",
        nrs.items[0].git_remote
    );

    // Secret must not survive in snapshot JSON
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(
        !json.contains("ghp_tokenABC123456789012345678901234567890"),
        "GitHub PAT must not appear in snapshot JSON"
    );
}

// ---------------------------------------------------------------------------
// Test: username-only generic long token in git remote URL
// ---------------------------------------------------------------------------

#[test]
fn test_redaction_username_only_generic_token() {
    let mut snapshot = InspectionSnapshot::new();
    snapshot.non_rpm_software = Some(NonRpmSoftwareSection {
        items: vec![NonRpmItem {
            path: "/opt/internal-tool".into(),
            name: "internal-tool".into(),
            method: "git repo".into(),
            git_remote:
                "https://a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6@gitlab.com/corp/internal-tool.git".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });

    redact(&mut snapshot, &RedactOptions::default());

    let nrs = snapshot.non_rpm_software.as_ref().unwrap();
    assert!(
        !nrs.items[0]
            .git_remote
            .contains("a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6"),
        "long alphanumeric token must be masked in git remote URL, got: {}",
        nrs.items[0].git_remote
    );
    assert!(
        nrs.items[0].git_remote.contains("[REDACTED]"),
        "masked URL must contain [REDACTED], got: {}",
        nrs.items[0].git_remote
    );

    // Secret must not survive in snapshot JSON
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(
        !json.contains("a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6"),
        "generic token must not appear in snapshot JSON"
    );
}

// ===================================================================
// Absence proofs — planted secrets must not survive into ANY artifact
// ===================================================================

/// Build a snapshot with planted secrets in ALL Slice 2c surfaces.
fn snapshot_with_all_planted_secrets() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();

    // Config file with password
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: "/etc/myapp/db.conf".into(),
                content: "host=localhost\npassword=cfg_secret_42\nport=5432\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            // Audit rules and PAM configs are config entries now (§ 3.6),
            // so the config pass is the one that has to redact them.
            //
            // The secret sits on a rule line, not a comment line. The
            // deleted SELinux redaction loop had its own second pass over
            // comment lines ("secrets in comments are still secrets in
            // the file"); the config pass skips comment lines for every
            // config file, `is_comment_line` in the redaction engine.
            // Moving these two files onto the config pass therefore takes
            // the config-wide answer to that question rather than keeping
            // an audit-only one.
            ConfigFileEntry {
                path: "/etc/audit/rules.d/secret-test.rules".into(),
                category: ConfigCategory::Audit,
                content: "-w /etc/shadow -p wa -k password=audit_secret_33".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/pam.d/secret-test".into(),
                category: ConfigCategory::Pam,
                content: "auth required pam_exec.so password=pam_secret_11".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
    });

    // .env file with database URL
    snap.non_rpm_software = Some(NonRpmSoftwareSection {
        env_files: vec![ConfigFileEntry {
            path: "/opt/myapp/.env".into(),
            content: "DATABASE_URL=postgres://user:env_secret_99@host/db\nPORT=3000\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        items: vec![
            NonRpmItem {
                path: "/opt/myapp".into(),
                name: "myapp".into(),
                method: "git repo".into(),
                git_remote: "https://deploy:git_secret_66@github.com/corp/myapp.git".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            NonRpmItem {
                path: "/opt/tokenapp".into(),
                name: "tokenapp".into(),
                method: "git repo".into(),
                git_remote: "https://ghp_tokenOnlySecret990123456789012345678901@github.com/corp/tokenapp.git".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
    });

    // Scheduled tasks: cron, at, timer — including service_content blobs
    snap.scheduled_tasks = Some(ScheduledTaskSection {
        generated_timer_units: vec![GeneratedTimerUnit {
            name: "backup.timer".into(),
            command: "/usr/bin/backup --password=cron_secret_88".into(),
            service_content: "[Service]\nType=oneshot\nExecStart=/usr/bin/backup --password=svc_content_secret_44\n".into(),
            source_path: "/etc/cron.d/backup".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        at_jobs: vec![AtJob {
            file: "/var/spool/at/a00001".into(),
            command: "/usr/bin/sync --secret=atjob_secret_55".into(),
            user: "root".into(),
            ..Default::default()
        }],
        systemd_timers: vec![SystemdTimer {
            name: "deploy.timer".into(),
            exec_start: "/usr/local/bin/deploy --token=timer_secret_77".into(),
            source: "local".into(),
            path: "/etc/systemd/system/deploy.timer".into(),
            ..Default::default()
        }],
        ..Default::default()
    });

    snap
}

/// All planted secret values that must be absent from every artifact.
const PLANTED_SECRETS: &[&str] = &[
    "cfg_secret_42",
    "env_secret_99",
    "timer_secret_77",
    "cron_secret_88",
    "atjob_secret_55",
    "audit_secret_33",
    "pam_secret_11",
    "git_secret_66",
    "svc_content_secret_44",
    "ghp_tokenOnlySecret990123456789012345678901",
];

// ---------------------------------------------------------------------------
// Absence Test 7: Snapshot JSON must not contain any planted secret
// ---------------------------------------------------------------------------

#[test]
fn test_planted_secret_absent_from_snapshot_json() {
    let mut snapshot = snapshot_with_all_planted_secrets();
    redact(&mut snapshot, &RedactOptions::default());

    let json = serde_json::to_string_pretty(&snapshot).expect("snapshot must serialize to JSON");

    for secret in PLANTED_SECRETS {
        assert!(
            !json.contains(secret),
            "planted secret '{}' must not appear in snapshot JSON",
            secret
        );
    }
}

// ---------------------------------------------------------------------------
// Absence Test 8: Containerfile must not contain any planted secret
// ---------------------------------------------------------------------------

#[test]
fn test_planted_secret_absent_from_containerfile() {
    use inspectah_pipeline::render::containerfile::render_containerfile;

    let mut snapshot = snapshot_with_all_planted_secrets();
    redact(&mut snapshot, &RedactOptions::default());

    let containerfile = render_containerfile(&snapshot, None, None);

    for secret in PLANTED_SECRETS {
        assert!(
            !containerfile.contains(secret),
            "planted secret '{}' must not appear in Containerfile",
            secret
        );
    }
}

// ---------------------------------------------------------------------------
// Absence Test 9: Config tree files must not contain any planted secret
// ---------------------------------------------------------------------------

#[test]
fn test_planted_secret_absent_from_config_tree() {
    use inspectah_pipeline::render::configtree::write_config_tree;
    use std::fs;

    let mut snapshot = snapshot_with_all_planted_secrets();
    redact(&mut snapshot, &RedactOptions::default());

    let dir = tempfile::TempDir::new().unwrap();
    write_config_tree(&snapshot, dir.path(), &VerifiedUploads::new()).unwrap();

    // Walk ALL files under the output directory and check each one
    fn check_dir_recursive(path: &std::path::Path, secrets: &[&str]) {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    check_dir_recursive(&p, secrets);
                } else if p.is_file() {
                    let content = fs::read_to_string(&p).unwrap_or_default();
                    for secret in secrets {
                        assert!(
                            !content.contains(secret),
                            "planted secret '{}' must not appear in config tree file {:?}",
                            secret,
                            p
                        );
                    }
                }
            }
        }
    }

    check_dir_recursive(dir.path(), PLANTED_SECRETS);
}

// ---------------------------------------------------------------------------
// Absence Test 10: Audit report must not contain any planted secret
// ---------------------------------------------------------------------------

#[test]
fn test_planted_secret_absent_from_audit_report() {
    use inspectah_pipeline::render::audit::render_audit;

    let mut snapshot = snapshot_with_all_planted_secrets();
    redact(&mut snapshot, &RedactOptions::default());

    let audit = render_audit(&snapshot, &Default::default());

    for secret in PLANTED_SECRETS {
        assert!(
            !audit.contains(secret),
            "planted secret '{}' must not appear in audit report",
            secret
        );
    }
}

// ---------------------------------------------------------------------------
// Absence Test 11: Report HTML must not contain any planted secret
// ---------------------------------------------------------------------------

#[test]
fn test_planted_secret_absent_from_report_html() {
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_pipeline::render::report::render_report;

    let mut snapshot = snapshot_with_all_planted_secrets();
    redact(&mut snapshot, &RedactOptions::default());

    let html = render_report(&snapshot, &RenderContext { target: None });

    for secret in PLANTED_SECRETS {
        assert!(
            !html.contains(secret),
            "planted secret '{}' must not appear in report HTML",
            secret
        );
    }
}

// ---------------------------------------------------------------------------
// GitHub token under a key no credential pattern knows
// ---------------------------------------------------------------------------

/// A fake classic GitHub token, format-valid in prefix, length and
/// alphabet, laid out as driftify plants it.
const GITHUB_FAKE: &str = "ghp_xxxxxxxxxxxxDRIFTIFYFAKExxxxxxxxxxxx";

/// An app config holding a GitHub token under `github_pat`, which is no
/// credential key name: redaction finds it by its prefix, the secrets
/// review lists the file and line with the placeholder form, and no file
/// of the export carries the token. A credential-free file beside it comes
/// through byte-identical.
#[test]
fn test_github_token_under_an_unknown_key_is_redacted_and_reviewed() {
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_pipeline::render::render_all;
    use inspectah_pipeline::render::secrets::render_secrets_review;

    assert_eq!(GITHUB_FAKE.len(), 40, "ghp_ plus 36 characters");
    let clean = "[app]\nname = demo\nrepo = https://github.com/corp/app.git\nlog_level = info\n";
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: "/etc/myapp/app.conf".into(),
                content: format!("[app]\nname = demo\n\ngithub_pat = {GITHUB_FAKE}\n"),
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/myapp/clean.conf".into(),
                content: clean.into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
    });

    redact(&mut snapshot, &RedactOptions::default());

    let config = snapshot.config.as_ref().unwrap();
    assert_eq!(
        config.files[0].content,
        "[app]\nname = demo\n\ngithub_pat = REDACTED_GENERICCREDENTIAL_1\n"
    );
    assert_eq!(
        config.files[1].content, clean,
        "a credential-free file is unchanged"
    );
    let finding = snapshot
        .redactions
        .iter()
        .find(|f| f.path == "/etc/myapp/app.conf")
        .expect("a finding for app.conf");
    assert_eq!(finding.line, Some(4));
    assert!(
        !snapshot
            .redactions
            .iter()
            .any(|f| f.path == "/etc/myapp/clean.conf"),
        "no finding for the credential-free file"
    );

    let review = render_secrets_review(&snapshot);
    assert!(review.contains("## `/etc/myapp/app.conf`"), "{review}");
    assert!(
        review.contains("| 4 |") && review.contains("REDACTED_GENERICCREDENTIAL_<N>"),
        "{review}"
    );
    assert!(!review.contains("DRIFTIFYFAKE"), "{review}");

    let dir = tempfile::TempDir::new().unwrap();
    render_all(&snapshot, &RenderContext { target: None }, dir.path()).unwrap();
    let mut files = 0;
    for entry in walkdir::WalkDir::new(dir.path()) {
        let entry = entry.unwrap();
        if entry.file_type().is_file() {
            files += 1;
            let bytes = std::fs::read(entry.path()).unwrap();
            assert!(
                !String::from_utf8_lossy(&bytes).contains("DRIFTIFYFAKE"),
                "{:?} carries the token",
                entry.path()
            );
        }
    }
    assert!(files > 0, "the export wrote files");
    let shipped = dir.path().join("config/etc/myapp/clean.conf");
    assert_eq!(std::fs::read_to_string(shipped).unwrap(), clean);
}

/// A fake GitHub token, format-valid in prefix, length and alphabet, that
/// names where it was planted: `ghp_` then `tag` padded with `x` to 36.
fn github_fake(tag: &str) -> String {
    assert!(tag.len() <= 36, "{tag} is longer than a token body");
    format!("ghp_{tag:x<36}")
}

/// Every file `redact`'s output renders to, as `inspectah scan` writes
/// the export, that holds one of `tokens`: each as `token in path`.
fn rendered_files_holding(snapshot: &InspectionSnapshot, tokens: &[String]) -> Vec<String> {
    use inspectah_core::traits::renderer::RenderContext;
    use inspectah_pipeline::render::render_all;

    let dir = tempfile::TempDir::new().unwrap();
    render_all(snapshot, &RenderContext { target: None }, dir.path()).unwrap();
    let mut files = 0;
    let mut holding = Vec::new();
    for entry in walkdir::WalkDir::new(dir.path()) {
        let entry = entry.unwrap();
        if !entry.file_type().is_file() {
            continue;
        }
        files += 1;
        let text = String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap()).into_owned();
        for token in tokens {
            if text.contains(token.as_str()) {
                holding.push(format!("{token} in {:?}", entry.path()));
            }
        }
    }
    assert!(files > 0, "the export wrote files");
    holding
}

/// GitHub tokens commented out in each comment syntax a config file's
/// parser has (`#`, `;` in an INI file, `//` in `named.conf`): each is
/// redacted, reported at its line, listed in the secrets review, and no
/// rendered file carries it. Commenting a token out does not revoke it.
#[test]
fn test_commented_github_tokens_are_redacted_and_reviewed() {
    use inspectah_pipeline::render::secrets::render_secrets_review;

    let hash = github_fake("COMMENTHASH");
    let semicolon = github_fake("COMMENTSEMICOLON");
    let slashes = github_fake("COMMENTSLASHES");
    // (path, content, the token's line)
    let files = [
        (
            "/etc/myapp/app.conf",
            format!("[app]\nname = demo\n# github_pat = {hash}\n"),
            3,
        ),
        (
            "/etc/php.ini",
            format!("[gh]\n; github_pat = {semicolon}\n"),
            2,
        ),
        (
            "/etc/named.conf",
            format!("options {{\n  directory \"/var/named\";\n  // pat {slashes}\n}};\n"),
            3,
        ),
    ];
    let mut snapshot = InspectionSnapshot::new();
    snapshot.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: files
            .iter()
            .map(|(path, content, _)| ConfigFileEntry {
                path: (*path).into(),
                content: content.clone(),
                disposition: Disposition::included(),
                ..Default::default()
            })
            .collect(),
    });

    redact(&mut snapshot, &RedactOptions::default());

    let review = render_secrets_review(&snapshot);
    for (path, _, line) in &files {
        let lines: Vec<Option<i32>> = snapshot
            .redactions
            .iter()
            .filter(|f| f.path == *path)
            .map(|f| f.line)
            .collect();
        assert_eq!(lines, vec![Some(*line)], "{path}");
        assert!(review.contains(&format!("## `{path}`")), "{review}");
    }
    let config = snapshot.config.as_ref().unwrap();
    assert_eq!(
        config.files[0].content,
        "[app]\nname = demo\n# github_pat = REDACTED_GENERICCREDENTIAL_1\n"
    );
    let tokens = [hash, semicolon, slashes];
    let json = serde_json::to_string(&snapshot).unwrap();
    for token in &tokens {
        assert!(!json.contains(token.as_str()), "{token} in the snapshot");
        assert!(!review.contains(token.as_str()), "{token} in the review");
    }
    let holding = rendered_files_holding(&snapshot, &tokens);
    assert!(holding.is_empty(), "{holding:#?}");
}
