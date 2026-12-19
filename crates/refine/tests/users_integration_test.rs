//! End-to-end integration tests for user/group materialization pipeline.
//!
//! These tests exercise the full round-trip: snapshot construction,
//! refinement ops, sensitivity detection, tarball export, content
//! verification, and preview-export parity.

use std::collections::BTreeSet;
use std::path::Path;

use inspectah_core::baseline::{BaselineData, ResolutionStrategy, TargetImageIdentity};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::redaction::RedactionState;
use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
use inspectah_pipeline::render::users::CredentialsInImage;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{RefinementOp, UserPasswordOp};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Collect all file entries from a tarball as a sorted set of paths.
/// Directories are excluded — only regular file paths.
fn tarball_file_set(tarball_path: &Path) -> BTreeSet<String> {
    let file = std::fs::File::open(tarball_path).unwrap();
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    let mut files = BTreeSet::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        if entry.header().entry_type().is_file() {
            let path = entry.path().unwrap().to_string_lossy().into_owned();
            files.insert(path);
        }
    }
    files
}

/// Extract a specific file's content from a tarball as a String.
fn read_tarball_file(tarball_path: &Path, filename: &str) -> String {
    let file = std::fs::File::open(tarball_path).unwrap();
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path().unwrap().to_string_lossy().into_owned();
        if path == filename {
            let mut content = String::new();
            std::io::Read::read_to_string(&mut entry, &mut content).unwrap();
            return content;
        }
    }
    panic!("file '{filename}' not found in tarball");
}

/// The target image every snapshot here was scanned against.
const TARGET: &str = "registry.redhat.io/rhel9/rhel-bootc:9.4";

/// `snap` scanned against [`TARGET`], whose base holds `root`, `wheel`
/// and `users`, as baseline extraction records them. Image delivery
/// needs it to tell the base's groups from the ones to create.
fn aimed_at_target(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    snap.target_image = TargetImageIdentity {
        image_ref: TARGET.into(),
        strategy: ResolutionStrategy::OsRelease,
    };
    let mut base = BaselineData {
        image_digest: "sha256:0000".into(),
        packages: Default::default(),
        extracted_at: "2026-12-16T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    };
    for (name, gid) in [("root", 0), ("wheel", 10), ("users", 100)] {
        base.accounts
            .groups
            .insert(AccountName::parse(name).expect("a group name"), gid);
    }
    snap.baseline = base;
    crate::own_base::with_own_base(snap)
}

/// Build a snapshot with alice (user), docker (group), SSH key, password hash,
/// and a valid redaction state so tarball import accepts it.
fn snapshot_with_alice() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot {
        schema_version: inspectah_core::snapshot::SCHEMA_VERSION,
        sensitive_snapshot: true,
        rpm: Some(Default::default()),
        users_groups: Some(UserGroupSection {
            users: vec![serde_json::json!({
                "name": "alice",
                "uid": 1001,
                "gid": 1001,
                "include": true,
                "password_choice": "preserve",
                "password_hash": "$6$rounds=5000$saltsalt$hashhashhashhash",
                "home": "/home/alice",
                "shell": "/bin/bash",
                "ssh_keys": ["ssh-rsa AAAAB3testkey alice@host"],
                "source": "custom",
                "supplementary_groups": ["docker"],
                "primary_group": "alice",
                "group_gids": {"alice": 1001, "docker": 1010},
                "ssh_key_count": 1
            })],
            groups: vec![serde_json::json!({
                "name": "docker",
                "gid": 1010,
                "source": "custom",
                "include": true
            })],
            ..Default::default()
        }),
        ..Default::default()
    };
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah 0.8.0".into(),
        config_hash: "abc123".into(),
    });
    aimed_at_target(snap)
}

// ---------------------------------------------------------------------------
// Test 1: Full pipeline — users/groups materialization
// ---------------------------------------------------------------------------

#[test]
fn full_pipeline_users_groups_materialization() {
    // 1. Create snapshot with users, groups, SSH keys, password hash
    let snap = snapshot_with_alice();
    let mut session = RefineSession::new(snap);

    // 2. Deliver local users to the image too
    session
        .apply(RefinementOp::SetLocalUserDelivery {
            delivery: LocalUserDelivery::Image,
        })
        .unwrap();

    // 3. Verify is_sensitive returns true (password hash with preserve choice)
    //    After setting Image delivery, the password_choice stays "preserve"
    //    and password_hash is non-empty — but is_sensitive checks for
    //    password_choice == "new". So set a new password to trigger sensitivity.
    session
        .apply(RefinementOp::UserPassword(
            inspectah_refine::types::UserPasswordOp::New {
                username: "alice".into(),
                hash: Some("$6$rounds=5000$newsalt$newhash".into()),
            },
        ))
        .unwrap();

    assert!(
        session.is_sensitive(),
        "session must be sensitive when a user has password_choice='new' with a hash"
    );

    // 4. Export tarball
    let tempdir = tempfile::tempdir().unwrap();
    let tarball_path = tempdir.path().join("output.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball_path)
        .unwrap();

    // 5. Verify tarball contains expected user artifacts.
    //    Tarball uses the filename stem as a top-level prefix —
    //    "output.tar.gz" → prefix "output/".
    let files = tarball_file_set(&tarball_path);

    assert!(
        files.contains("output/inspectah-users.ks"),
        "tarball must contain inspectah-users.ks, got: {files:?}"
    );
    assert!(
        files.contains("output/inspectah-users.toml"),
        "tarball must contain inspectah-users.toml, got: {files:?}"
    );
    assert!(
        !files.iter().any(|f| f.starts_with("output/users/")),
        "keys are provisioned, not staged: no users/ tree, got: {files:?}"
    );
    assert!(
        files.contains("output/Containerfile"),
        "tarball must contain Containerfile, got: {files:?}"
    );

    // 6. Verify Containerfile content
    let containerfile = read_tarball_file(&tarball_path, "output/Containerfile");

    assert!(
        containerfile.contains("groupadd"),
        "Containerfile must contain groupadd, got:\n{containerfile}"
    );
    assert!(
        containerfile.contains("useradd"),
        "Containerfile must contain useradd, got:\n{containerfile}"
    );
    assert!(
        containerfile.contains("chpasswd -e"),
        "Containerfile must contain chpasswd -e, got:\n{containerfile}"
    );
    assert!(
        containerfile.contains("RUN useradd -M -u 1001 -g alice -G docker"),
        "Containerfile must add alice with useradd -M, got:\n{containerfile}"
    );
    assert!(
        !containerfile.contains("COPY users/") && !containerfile.contains("install -d -m 700"),
        "Containerfile must not copy keys or make a .ssh directory, got:\n{containerfile}"
    );

    // 7. Verify KS has groups before users
    let ks = read_tarball_file(&tarball_path, "output/inspectah-users.ks");
    let group_pos = ks
        .find("group --name=docker")
        .expect("KS must contain group directive");
    let user_pos = ks
        .find("user --name=alice")
        .expect("KS must contain user directive");
    assert!(
        group_pos < user_pos,
        "KS must render groups before users (group at {group_pos}, user at {user_pos})"
    );

    // 8. Verify re-import preserves the projected delivery switch
    let session2 = inspectah_refine::tarball::from_tarball(&tarball_path).unwrap();
    let projected = session2.snapshot_projected();
    assert_eq!(
        projected
            .users_groups
            .as_ref()
            .expect("re-imported snapshot must have users_groups")
            .local_user_delivery,
        LocalUserDelivery::Image,
        "re-imported snapshot must preserve local_user_delivery=image"
    );
}

// ---------------------------------------------------------------------------
// Test 1b: The delivery switch round-trips through export and undo
// ---------------------------------------------------------------------------

/// The Containerfile of the session's export.
fn exported_containerfile(session: &RefineSession) -> String {
    let tempdir = tempfile::tempdir().unwrap();
    let tarball_path = tempdir.path().join("output.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball_path)
        .unwrap();
    read_tarball_file(&tarball_path, "output/Containerfile")
}

#[test]
fn set_local_user_delivery_round_trips() {
    let mut session = RefineSession::new(snapshot_with_alice());
    assert!(
        !exported_containerfile(&session).contains("# === Users and Groups ==="),
        "provisioning: no users block"
    );

    session
        .apply(RefinementOp::SetLocalUserDelivery {
            delivery: LocalUserDelivery::Image,
        })
        .unwrap();
    let containerfile = exported_containerfile(&session);
    assert!(
        containerfile.contains("# === Users and Groups ===")
            && containerfile.contains("RUN useradd -M -u 1001 -g alice -G docker"),
        "image: the users block creates alice, got:\n{containerfile}"
    );

    session.undo().unwrap();
    let containerfile = exported_containerfile(&session);
    assert!(
        !containerfile.contains("# === Users and Groups ==="),
        "after undo: no users block, got:\n{containerfile}"
    );
}

/// A fleet host named `name`: `alice` in `wheel`, scanned against
/// [`TARGET`].
fn fleet_host(name: &str) -> InspectionSnapshot {
    let mut snap = aimed_at_target(InspectionSnapshot::new());
    snap.meta.insert("hostname".into(), serde_json::json!(name));
    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({
            "name": "alice",
            "uid": 1001,
            "gid": 1001,
            "home": "/home/alice",
            "shell": "/bin/bash",
            "source": "custom",
            "primary_group": "alice",
            "supplementary_groups": ["wheel"],
            "group_gids": {"alice": 1001, "wheel": 10},
        })],
        groups: vec![serde_json::json!({
            "name": "wheel",
            "gid": 10,
            "source": "custom",
            "members": ["alice"],
        })],
        ..Default::default()
    });
    snap
}

/// The aggregate of two [`fleet_host`]s.
fn fleet() -> InspectionSnapshot {
    let (facts, _) = inspectah_pipeline::defaults::merge_fleet(
        vec![fleet_host("web-01"), fleet_host("web-02")],
        None,
        None,
    )
    .expect("the hosts merge");
    inspectah_pipeline::defaults::decide_fleet(facts)
}

/// A fleet aimed at the target its hosts were scanned against has that
/// base's accounts, so Image delivery copies the base's `wheel`. A
/// `--target-image` no input was scanned against is refused when the
/// hosts merge, so no fleet reaches refine without its target's base.
#[test]
fn image_delivery_needs_the_target_baseline() {
    assert!(
        inspectah_pipeline::defaults::merge_fleet(
            vec![fleet_host("web-01"), fleet_host("web-02")],
            None,
            Some("quay.io/example/other-bootc:1"),
        )
        .is_err(),
        "an unscanned target is refused"
    );

    let mut session = RefineSession::new(fleet());
    session
        .apply(RefinementOp::SetLocalUserDelivery {
            delivery: LocalUserDelivery::Image,
        })
        .expect("the fleet's own target has its baseline");
    let containerfile = exported_containerfile(&session);
    assert!(
        containerfile.contains("grep '^wheel:' /usr/lib/group >> /etc/group")
            && !containerfile.contains("groupadd -g 10 wheel"),
        "the base's wheel is copied, not created:\n{containerfile}"
    );
}

/// A saved Image choice resumes on a fleet whose target has its
/// baseline.
#[test]
fn replay_resumes_image_delivery_where_the_baseline_is() {
    use crate::helpers::{write_session_at, write_tarball};
    use inspectah_refine::types::TimelineEntry;
    let delivery = |delivery| TimelineEntry::Op(RefinementOp::SetLocalUserDelivery { delivery });
    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("fleet.tar.gz");

    write_tarball(&tarball, &fleet());
    write_session_at(&tarball, vec![delivery(LocalUserDelivery::Image)], 1);
    let resumed = RefineSession::resume_from(&tarball)
        .expect("the fleet's own target has its baseline")
        .expect("a session file");
    assert_eq!(
        resumed.decisions().local_user_delivery,
        LocalUserDelivery::Image
    );
}

/// The preserved-hash disclosure has one source, the users plan: the flag
/// refine projects for its notice, the notice in the exported Markdown
/// audit and the one in the HTML audit report of the same projected
/// snapshot agree, through the switch, a password change and undo. The
/// refine export leaves the HTML report out, so it is rendered here.
#[test]
fn preserved_hash_disclosure_agrees_across_refine_and_both_audits() {
    const NOTICE: &str = "written into an image layer";
    let agree = |session: &RefineSession, written: bool, step: &str| {
        assert_eq!(
            session.decisions().credentials_in_image.hashes,
            written,
            "{step}: the projected flag"
        );
        let tempdir = tempfile::tempdir().unwrap();
        let tarball_path = tempdir.path().join("output.tar.gz");
        session
            .export_plan(session.generation())
            .expect("the generation matches")
            .render(&tarball_path)
            .unwrap();
        let markdown = read_tarball_file(&tarball_path, "output/audit-report.md");
        let html = inspectah_pipeline::render::report::render_report(
            &session.snapshot_projected(),
            &RenderContext { target: None },
        );
        for (report, audit) in [("audit-report.md", markdown), ("audit-report.html", html)] {
            assert_eq!(
                audit.matches(NOTICE).count(),
                usize::from(written),
                "{step}, {report}:\n{audit}"
            );
        }
    };

    // alice is at preserve with a crypt hash.
    let mut session = RefineSession::new(snapshot_with_alice());
    agree(&session, false, "provisioning");

    session
        .apply(RefinementOp::SetLocalUserDelivery {
            delivery: LocalUserDelivery::Image,
        })
        .unwrap();
    agree(&session, true, "image, alice at preserve");

    session
        .apply(RefinementOp::UserPassword(UserPasswordOp::None {
            username: "alice".into(),
        }))
        .unwrap();
    agree(&session, false, "image, alice at none");

    session.undo().unwrap();
    agree(&session, true, "after undo");
}

/// A fleet whose hosts hold different hashes for alice: the merge keeps
/// neither, and its password notice states that as what the merge did.
/// A password set in refine then reaches the kickstart, and the notice,
/// which still rides every export, stays true beside it; undo takes the
/// password back out. Neither host's hash is ever written.
#[test]
fn password_notice_stays_true_after_a_password_edit() {
    const HOST_A_HASH: &str = "$6$hosta$madeupmadeupmadeup";
    const HOST_B_HASH: &str = "$6$hostb$madeupmadeupmadeup";
    const TYPED_HASH: &str = "$6$typed$madeupmadeupmadeup";
    const NOTICE: &str = "The user alice differs across hosts in its password: the merge took \
         neither host's and left it with none. inspectah cannot tell which host is right, so it \
         takes the value that grants least. If the image needs another value, set it in the \
         exported files.";
    let host = |name: &str, hash: &str| {
        let mut snap = fleet_host(name);
        snap.preserved_credentials = true;
        let alice = &mut snap.users_groups.as_mut().expect("users").users[0];
        alice["password_status"] = serde_json::json!("hash");
        alice["password_choice"] = serde_json::json!("preserve");
        alice["password_hash"] = serde_json::json!(hash);
        snap
    };
    let (facts, _) = inspectah_pipeline::defaults::merge_fleet(
        vec![host("web-01", HOST_A_HASH), host("web-02", HOST_B_HASH)],
        None,
        None,
    )
    .expect("the hosts merge");
    let mut session = RefineSession::new(inspectah_pipeline::defaults::decide_fleet(facts));

    // The kickstart and the warning lines of the session's export.
    let export = |session: &RefineSession, step: &str| {
        let tempdir = tempfile::tempdir().unwrap();
        let tarball_path = tempdir.path().join("output.tar.gz");
        let warnings: Vec<String> = session
            .export_plan(session.generation())
            .expect("the generation matches")
            .render(&tarball_path)
            .unwrap()
            .iter()
            .filter_map(|w| w.text().map(str::to_owned))
            .collect();
        let kickstart = read_tarball_file(&tarball_path, "output/inspectah-users.ks");
        assert!(
            warnings.iter().any(|w| w == NOTICE),
            "{step}: the notice rides the export: {warnings:?}"
        );
        assert!(
            !warnings.iter().any(|w| w.contains("sets no password")),
            "{step}: no line claims the export sets no password: {warnings:?}"
        );
        for hash in [HOST_A_HASH, HOST_B_HASH] {
            assert!(!kickstart.contains(hash), "{step}: {hash}:\n{kickstart}");
        }
        kickstart
    };

    let kickstart = export(&session, "merged");
    assert!(!kickstart.contains("--password="), "merged:\n{kickstart}");

    session
        .apply(RefinementOp::UserPassword(UserPasswordOp::New {
            username: "alice".into(),
            hash: Some(TYPED_HASH.into()),
        }))
        .unwrap();
    let kickstart = export(&session, "new password");
    assert!(
        kickstart.contains(&format!("--iscrypted --password={TYPED_HASH}")),
        "new password:\n{kickstart}"
    );

    session.undo().unwrap();
    let kickstart = export(&session, "after undo");
    assert!(
        !kickstart.contains("--password="),
        "after undo:\n{kickstart}"
    );
}

/// The view's credential fields under Image delivery: alice's preserved
/// hash and kept key go into the image, and bob, with neither a password
/// nor a key, is the one user who cannot log in. The serialized view has
/// the new fields and not the old one.
#[test]
fn view_carries_credentials_in_image_and_users_without_login() {
    let mut snap = snapshot_with_alice();
    let section = snap.users_groups.as_mut().expect("users");
    section.users.push(serde_json::json!({
        "name": "bob",
        "uid": 1002,
        "gid": 1002,
        "include": true,
        "password_choice": "none",
        "home": "/home/bob",
        "shell": "/bin/bash",
        "source": "custom",
        "primary_group": "bob",
        "group_gids": {"bob": 1002},
        "ssh_key_count": 0
    }));
    let mut session = RefineSession::new(snap);
    assert_eq!(
        session.decisions().credentials_in_image,
        CredentialsInImage::default(),
        "provisioning"
    );
    assert!(session.decisions().image_users_without_login.is_empty());

    session
        .apply(RefinementOp::SetLocalUserDelivery {
            delivery: LocalUserDelivery::Image,
        })
        .unwrap();
    let decisions = session.decisions();
    assert_eq!(
        decisions.credentials_in_image,
        CredentialsInImage {
            hashes: true,
            keys: true,
        }
    );
    assert_eq!(decisions.image_users_without_login, vec!["bob"]);

    let serialized = serde_json::to_value(decisions).unwrap();
    assert_eq!(
        serialized["credentials_in_image"],
        serde_json::json!({"hashes": true, "keys": true})
    );
    assert_eq!(
        serialized["image_users_without_login"],
        serde_json::json!(["bob"])
    );
    let fields = serialized.as_object().unwrap();
    assert!(
        !fields.keys().any(|k| k.starts_with("preserved_hash")),
        "the old flag is gone: {serialized}"
    );
}

// ---------------------------------------------------------------------------
// Test 2: Preview-export parity for user artifacts
// ---------------------------------------------------------------------------

#[test]
fn preview_export_parity_for_user_artifacts() {
    // 1. Create snapshot and deliver users to the image
    let snap = snapshot_with_alice();
    let mut session = RefineSession::new(snap);

    session
        .apply(RefinementOp::SetLocalUserDelivery {
            delivery: LocalUserDelivery::Image,
        })
        .unwrap();

    // 2. Read the LIVE preview seam — containerfile_preview from view()
    let preview_containerfile = session.view().containerfile_preview.clone();

    // 3. Render KS and TOML from projected snapshot (same as /api/user-preview)
    let projected = session.snapshot_projected();
    let preview_ks = inspectah_pipeline::render::users::render_kickstart(&projected);
    let preview_toml = inspectah_pipeline::render::users::render_blueprint_toml(&projected);

    // 4. Export tarball
    let tempdir = tempfile::tempdir().unwrap();
    let tarball_path = tempdir.path().join("output.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball_path)
        .unwrap();

    // 5. Read the same files from the tarball.
    //    Tarball uses the filename stem as a top-level prefix —
    //    "output.tar.gz" → prefix "output/".
    let export_containerfile = read_tarball_file(&tarball_path, "output/Containerfile");
    let export_ks = read_tarball_file(&tarball_path, "output/inspectah-users.ks");
    let export_toml = read_tarball_file(&tarball_path, "output/inspectah-users.toml");

    // 6. Assert byte-equality between preview and export
    assert_eq!(
        preview_containerfile, export_containerfile,
        "Containerfile preview and export must be byte-identical"
    );
    assert_eq!(
        preview_ks, export_ks,
        "Kickstart preview and export must be byte-identical"
    );
    assert_eq!(
        preview_toml, export_toml,
        "Blueprint TOML preview and export must be byte-identical"
    );
}

// ---------------------------------------------------------------------------
// Test 3: Collector-shaped snapshot preserves trust cues through projection
// ---------------------------------------------------------------------------

#[test]
fn collector_shaped_snapshot_preserves_trust_cues() {
    // Build a snapshot matching real collector output shape with all enrichment fields
    let mut snap = InspectionSnapshot::new();
    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({
            "name": "alice", "uid": 1000, "gid": 1000,
            "shell": "/bin/bash", "home": "/home/alice",
            "classification": "interactive",
            "classification_rationale": "bash shell, home at /home/alice, password set, has sudo, 1 SSH key, member of wheel",
            "password_status": "password_set",
            "has_sudo": true,
            "has_subuid": true,
            "ssh_key_count": 1,
            "supplementary_groups": ["wheel", "docker"],
            "password_choice": "none"
        })],
        groups: vec![serde_json::json!({"name": "alice", "gid": 1000, "source": "custom"})],
        ..Default::default()
    });

    let session = RefineSession::new(snap);
    let projected = session.snapshot_projected();
    let user = &projected.users_groups.as_ref().unwrap().users[0];

    // All trust-cue fields must survive projection
    assert_eq!(user["classification"], "interactive");
    assert!(
        user["classification_rationale"]
            .as_str()
            .unwrap()
            .contains("bash shell")
    );
    assert_eq!(user["has_sudo"], true);
    assert_eq!(user["has_subuid"], true);
    assert_eq!(user["ssh_key_count"], 1);
    assert_eq!(user["password_status"], "password_set");
    assert_eq!(user["password_choice"], "none");
    let groups = user["supplementary_groups"].as_array().unwrap();
    assert!(groups.iter().any(|g| g == "wheel"));
}

// ---------------------------------------------------------------------------
// Test 4: Refine-time sensitivity upgrades redaction state
// ---------------------------------------------------------------------------

#[test]
fn refine_time_sensitivity_upgrades_redaction_state() {
    let mut snap = InspectionSnapshot::new();
    snap.redaction_state = Some(RedactionState::FullyRedacted {
        redacted_by: "inspectah 0.8.0".into(),
        config_hash: "abc".into(),
    });
    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({"name": "alice", "uid": 1000})],
        ..Default::default()
    });

    let mut session = RefineSession::new(snap);
    session
        .apply(RefinementOp::UserPassword(UserPasswordOp::New {
            username: "alice".into(),
            hash: Some("$6$salt$hash".into()),
        }))
        .unwrap();

    let projected = session.snapshot_projected();
    assert!(projected.sensitive_snapshot, "projected must be sensitive");
    assert!(
        matches!(
            projected.redaction_state,
            Some(RedactionState::SensitiveRetained { .. })
        ),
        "redaction_state must upgrade to SensitiveRetained"
    );
}

// ---------------------------------------------------------------------------
// Test 5: is_sensitive detects new password on projected state
// ---------------------------------------------------------------------------

#[test]
fn is_sensitive_detects_new_password() {
    let mut snap = InspectionSnapshot::new();
    snap.users_groups = Some(UserGroupSection {
        users: vec![serde_json::json!({"name": "bob", "uid": 1001})],
        ..Default::default()
    });

    let mut session = RefineSession::new(snap);
    assert!(
        !session.is_sensitive(),
        "session must not be sensitive before any password ops"
    );

    session
        .apply(RefinementOp::UserPassword(UserPasswordOp::New {
            username: "bob".into(),
            hash: Some("$6$rounds=5000$salt$hash".into()),
        }))
        .unwrap();

    assert!(
        session.is_sensitive(),
        "session must be sensitive after setting a new password"
    );
}
