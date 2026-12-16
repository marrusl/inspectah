//! The fleet notices of the convergence spec § 10 through the real
//! commands: `inspectah aggregate` prints one line per account whose ids
//! differ and one for the hosts' changes it did not carry, and refine's
//! export of the aggregate returns the same lines.

use std::path::{Path, PathBuf};

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership, OwnershipSection,
    PathRecord, UserLookup,
};
use inspectah_core::types::storage::{StorageSection, VarDirectory};
use inspectah_pipeline::render;
use inspectah_pipeline::render::tarball::create_tarball;

const APP: &str = "/etc/appsvc/app.conf";

fn name(n: &str) -> AccountName {
    AccountName::parse(n).expect("an account name")
}

fn owned(id: u32, bits: u16) -> Ownership {
    let appsvc = AccountRef::Named {
        name: name("appsvc"),
        id,
    };
    Ownership::Recorded {
        owner: appsvc.clone(),
        group: appsvc,
        mode: Mode::new(bits).expect("a mode"),
    }
}

/// A host holding `appsvc` at `id`, owning a carried config file and its
/// `/var` directory, plus the config files `extra`.
fn host(hostname: &str, id: u32, extra: &[(&str, &str)]) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.meta
        .insert("hostname".into(), serde_json::json!(hostname));
    snap.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    let mut files = vec![ConfigFileEntry {
        path: APP.into(),
        content: "x\n".into(),
        ..Default::default()
    }];
    files.extend(extra.iter().map(|(path, content)| ConfigFileEntry {
        path: (*path).into(),
        content: (*content).into(),
        ..Default::default()
    }));
    snap.config = Some(ConfigSection {
        files,
        ..Default::default()
    });
    let mut ownership = OwnershipSection::default();
    ownership.paths.insert(
        Destination::new(APP).expect("a destination"),
        PathRecord::File {
            host: owned(id, 0o640),
            clamp: None,
        },
    );
    ownership.users.insert(
        name("appsvc"),
        UserLookup::Found(HostUser {
            uid: id,
            primary_group: AccountRef::Named {
                name: name("appsvc"),
                id,
            },
            home: "/var/lib/appsvc".into(),
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    ownership.groups.insert(
        name("appsvc"),
        GroupLookup::Found(HostGroup {
            gid: id,
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    snap.ownership = Some(ownership);
    snap.storage = Some(StorageSection {
        var_directories: vec![VarDirectory {
            path: "/var/lib/appsvc".into(),
            backing: None,
            ownership: owned(id, 0o750),
        }],
        ..Default::default()
    });
    snap
}

/// `snap` rendered and packed as a scan tarball in `dir`.
fn scan_tarball(snap: &InspectionSnapshot, dir: &Path) -> PathBuf {
    let snap = &crate::own_base::with_own_base(snap.clone());
    let label = snap.meta["hostname"]
        .as_str()
        .expect("a hostname")
        .to_string();
    let tree = dir.join(&label);
    render::render_all(snap, &RenderContext { target: None }, &tree).expect("the host renders");
    let tarball = dir.join(format!("{label}.tar.gz"));
    create_tarball(
        &tree,
        &tarball,
        &label,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the scan tarball packs");
    tarball
}

/// The notice lines a stderr holds, without their `Notice: ` label.
fn notices(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter_map(|l| l.strip_prefix("Notice: "))
        .collect()
}

/// § 10: one warning line per account whose ids differ, with the
/// consequence, and one for the host changes left out, from the aggregate
/// command; refine's export of the aggregate returns the same lines.
#[test]
fn aggregate_command_and_export_print_the_fleet_notices() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tarballs = vec![
        scan_tarball(
            &host("web-1", 1001, &[("/etc/only-web-1.conf", "hardened\n")]),
            dir.path(),
        ),
        scan_tarball(&host("web-2", 1001, &[]), dir.path()),
        scan_tarball(&host("db-3", 2001, &[]), dir.path()),
    ];
    let aggregate = dir.path().join("aggregate.tar.gz");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_inspectah"))
        .arg("aggregate")
        .args(&tarballs)
        .arg("--ack-sensitive")
        .arg("--output-file")
        .arg(&aggregate)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("inspectah aggregate runs");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{stderr}");
    let printed = notices(&stderr);

    let user: Vec<&&str> = printed
        .iter()
        .filter(|l| l.starts_with("The user appsvc has different ids on different hosts."))
        .collect();
    assert_eq!(user.len(), 1, "one line for the user:\n{stderr}");
    for part in [
        "Where the image creates it, it gets id 1001: the image creates its accounts before \
         any package, those with a fixed id first.",
        "Where provisioning creates it, id 1001 is written, but the installer decides the \
         order it creates accounts in, so an account created earlier may already hold that id.",
        "Hosts also hold it at 2001 (db-3).",
        "Directories recorded as its: /var/lib/appsvc.",
        "so pinning the id repairs nothing already on disk.",
    ] {
        assert!(user[0].contains(part), "{part:?} in {}", user[0]);
    }
    assert_eq!(
        printed
            .iter()
            .filter(|l| l.starts_with("The group appsvc has different ids"))
            .count(),
        1,
        "one line for the group:\n{stderr}"
    );
    let changes: Vec<&&str> = printed
        .iter()
        .filter(|l| l.starts_with("The image leaves out content some hosts changed."))
        .collect();
    assert_eq!(changes.len(), 1, "one host changes line:\n{stderr}");
    assert!(
        changes[0].contains("not on every host, 1;") && changes[0].contains("/etc/only-web-1.conf"),
        "{}",
        changes[0]
    );

    // Refine's export of the aggregate returns the same lines, in the
    // same order.
    let session =
        inspectah_refine::tarball::from_tarball(&aggregate).expect("refine opens the aggregate");
    let warnings = session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&dir.path().join("export.tar.gz"))
        .expect("the export writes");
    let exported: Vec<&str> = warnings
        .iter()
        .map(|w| w.text())
        .filter(|t| t.contains("has different ids") || t.starts_with("The image leaves out"))
        .collect();
    let from_cli: Vec<&str> = printed
        .iter()
        .copied()
        .filter(|t| t.contains("has different ids") || t.starts_with("The image leaves out"))
        .collect();
    assert_eq!(exported, from_cli);
}
