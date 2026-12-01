//! Ownership and mode follow the selected variant (convergence spec
//! § 6.10, "Which record ships"; decision 59): a fleet path's variants are
//! settled over their own holders, and refine's export, its Containerfile
//! and its tarball, carry the owner, group and mode of the variant the
//! operator selects or edits.

use std::collections::BTreeMap;
use std::path::Path;

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::config::{
    ConfigCategory, ConfigFileEntry, ConfigFileKind, ConfigSection,
};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    AccountRef, AccountSource, GroupLookup, HostGroup, HostUser, Mode, Ownership, OwnershipSection,
    PathRecord, UserLookup,
};
use inspectah_core::types::users::UserGroupSection;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ContentHash, ItemId, RefinementOp};

const APP: &str = "/etc/app/app.conf";
/// The winning variant: held by two hosts, `root:root 0644`.
const WINNER: &str = "workers=4\n";
/// The other variant: held by one host, `svc:svc 0600`, where `svc` is an
/// account only that host has.
const OTHER: &str = "workers=8\n";
const SVC: u32 = 990;

fn name(s: &str) -> AccountName {
    AccountName::parse(s).expect("valid name")
}

fn named(n: &str, id: u32) -> AccountRef {
    AccountRef::Named { name: name(n), id }
}

fn file(owner: &str, id: u32, mode: u16) -> PathRecord {
    PathRecord::File {
        host: Ownership::Recorded {
            owner: named(owner, id),
            group: named(owner, id),
            mode: Mode::new(mode).expect("mode"),
        },
        clamp: None,
    }
}

/// One host's snapshot holding `content` at [`APP`], recorded as `record`.
fn host(hostname: &str, content: &str, record: PathRecord) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.meta
        .insert("hostname".into(), serde_json::json!(hostname));
    snap.os_release = Some(OsRelease {
        version_id: "9.4".into(),
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        files: vec![ConfigFileEntry {
            path: APP.into(),
            kind: ConfigFileKind::Unowned,
            category: ConfigCategory::Other,
            content: content.into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut ownership = OwnershipSection::default();
    ownership
        .paths
        .insert(Destination::new(APP).expect("path"), record);
    snap.ownership = Some(ownership);
    snap.users_groups = Some(UserGroupSection::default());
    snap
}

/// `host` with the system account `svc` (user and group) it resolves.
fn with_svc(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    let ownership = snap.ownership.as_mut().expect("ownership");
    ownership.users.insert(
        name("svc"),
        UserLookup::Found(HostUser {
            uid: SVC,
            primary_group: named("svc", SVC),
            home: "/var/lib/svc".into(),
            shell: "/sbin/nologin".into(),
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    ownership.groups.insert(
        name("svc"),
        GroupLookup::Found(HostGroup {
            gid: SVC,
            source: AccountSource::LocalFiles,
            declared_by: None,
        }),
    );
    snap
}

/// The merged, decided fleet, through its JSON, as refine opens it.
fn fleet(hosts: Vec<InspectionSnapshot>) -> InspectionSnapshot {
    let hosts = hosts
        .into_iter()
        .map(|snap| {
            let json = snap.to_validated_json().expect("the host writes");
            InspectionSnapshot::load(&json).expect("the host reads back")
        })
        .collect();
    let (facts, _) = inspectah_core::aggregate::merge_snapshots(hosts, Some("fleet"), None)
        .expect("the hosts merge");
    let merged = inspectah_pipeline::defaults::decide_fleet(facts);
    let json = merged.to_validated_json().expect("the fleet writes");
    InspectionSnapshot::load(&json).expect("the fleet reads back")
}

fn two_variant_fleet() -> InspectionSnapshot {
    fleet(vec![
        host("a", WINNER, file("root", 0, 0o644)),
        host("b", WINNER, file("root", 0, 0o644)),
        with_svc(host("c", OTHER, file("svc", SVC, 0o600))),
    ])
}

fn select(content: &str) -> RefinementOp {
    RefinementOp::SelectVariant {
        item_id: ItemId::Config { path: APP.into() },
        target: ContentHash::from_content(content.as_bytes()),
        acknowledged: true,
    }
}

fn edit(content: &str, based_on: Option<&str>) -> RefinementOp {
    RefinementOp::EditVariant {
        item_id: ItemId::Config { path: APP.into() },
        content: content.into(),
        based_on: based_on.map(|c| ContentHash::from_content(c.as_bytes())),
        acknowledged: true,
    }
}

/// The export of `session`: its Containerfile and the mode of the staged
/// copy of [`APP`].
struct Export {
    containerfile: String,
    staged_mode: u32,
    members: BTreeMap<String, (u32, Vec<u8>)>,
}

fn export(session: &RefineSession, dir: &Path) -> Export {
    let tarball = dir.join(format!("export-{}.tar.gz", session.generation()));
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    let members = members(&tarball);
    let containerfile =
        String::from_utf8(members["Containerfile"].1.clone()).expect("the Containerfile is UTF-8");
    let staged_mode = members
        .get(&format!("config{APP}"))
        .unwrap_or_else(|| panic!("{APP} is staged: {:?}", members.keys()))
        .0;
    Export {
        containerfile,
        staged_mode,
        members,
    }
}

/// Every regular member of a tarball, by its path under the single
/// top-level directory, with its mode and content.
fn members(tarball: &Path) -> BTreeMap<String, (u32, Vec<u8>)> {
    let file = std::fs::File::open(tarball).expect("the tarball opens");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut out = BTreeMap::new();
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("entry");
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let raw = entry.path().expect("path").to_string_lossy().to_string();
        let path = raw.split_once('/').map_or(raw.clone(), |(_, p)| p.into());
        let mode = entry.header().mode().expect("mode") & 0o7777;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
        out.insert(path, (mode, bytes));
    }
    out
}

/// The `ownership.paths` record the projected snapshot ships at [`APP`].
fn shipped(session: &RefineSession) -> Option<PathRecord> {
    inspectah_refine::projection::row_ownership(&session.snapshot_projected(), APP)
}

fn assert_ships_svc(export: &Export, why: &str) {
    assert!(
        export
            .containerfile
            .contains(&format!("chown -h svc:svc {APP}")),
        "{why}: the Containerfile chowns {APP} to svc:svc:\n{}",
        export.containerfile
    );
    assert_eq!(export.staged_mode, 0o600, "{why}: the staged mode");
    // `svc` is only the other variant's host's account; the fleet's
    // accounts phase creates it once the variant that names it ships.
    assert!(
        export
            .containerfile
            .contains(&format!("useradd -r -M -u {SVC} -g svc")),
        "{why}: svc is created:\n{}",
        export.containerfile
    );
}

fn assert_ships_root(export: &Export, why: &str) {
    assert!(
        !export.containerfile.contains(&format!("svc:svc {APP}")),
        "{why}: the winner's root ownership ships:\n{}",
        export.containerfile
    );
    assert_eq!(export.staged_mode, 0o644, "{why}: the staged mode");
    assert!(
        !export.containerfile.contains("useradd -r -M -u"),
        "{why}: no carried file names svc, so it is not created:\n{}",
        export.containerfile
    );
}

/// Selecting the variant that did not win ships its own owner, group and
/// mode, and undo and redo of the selection move them back and forth.
#[test]
fn selected_nonwinning_variant_export_carries_its_owner_and_mode() {
    let dir = tempfile::tempdir().expect("tempdir");
    let snap = two_variant_fleet();
    let mut session = RefineSession::new(snap.clone());

    let untouched = export(&session, dir.path());
    assert_ships_root(&untouched, "by default");
    assert_eq!(shipped(&session), Some(file("root", 0, 0o644)));

    session.apply(select(OTHER)).expect("the selection applies");
    let selected = export(&session, dir.path());
    assert_ships_svc(&selected, "the other variant selected");
    assert_eq!(
        selected.members[&format!("config{APP}")].1,
        OTHER.as_bytes()
    );
    assert_eq!(shipped(&session), Some(file("svc", SVC, 0o600)));

    session.undo().expect("undo");
    assert_ships_root(&export(&session, dir.path()), "after undo");
    session.redo().expect("redo");
    assert_ships_svc(&export(&session, dir.path()), "after redo");

    session
        .apply(select(WINNER))
        .expect("the selection applies");
    let back = export(&session, dir.path());
    assert_ships_root(&back, "the winner selected again");
    assert_eq!(
        session.snapshot_projected().ownership,
        snap.ownership,
        "selecting the winner again restores the merged section"
    );
}

/// An `EditVariant` takes the ownership and mode of the variant it was
/// edited from: the selected one, the winner by default or the other
/// variant once selected, or the one `based_on` names, through a chain of
/// edits.
#[test]
fn edit_variant_inherits_source_ownership() {
    let dir = tempfile::tempdir().expect("tempdir");
    let snap = two_variant_fleet();

    // Edited from the default selection, the winner.
    let mut session = RefineSession::new(snap.clone());
    session
        .apply(edit("workers=5\n", None))
        .expect("the edit applies");
    assert_ships_root(&export(&session, dir.path()), "edited from the winner");
    assert_eq!(shipped(&session), Some(file("root", 0, 0o644)));

    // Edited after selecting the other variant, then edited again.
    let mut session = RefineSession::new(snap.clone());
    session.apply(select(OTHER)).expect("the selection applies");
    session
        .apply(edit("workers=9\n", None))
        .expect("the edit applies");
    assert_ships_svc(&export(&session, dir.path()), "edited from the other");
    session
        .apply(edit("workers=10\n", None))
        .expect("the second edit applies");
    assert_ships_svc(&export(&session, dir.path()), "an edit of the edit");
    assert_eq!(shipped(&session), Some(file("svc", SVC, 0o600)));
    session.undo().expect("undo");
    session.undo().expect("undo");
    assert_ships_svc(
        &export(&session, dir.path()),
        "the edits undone, the selection kept",
    );

    // `based_on` names the source even when the winner is selected.
    let mut session = RefineSession::new(snap);
    session
        .apply(edit("workers=11\n", Some(OTHER)))
        .expect("the edit applies");
    assert_ships_svc(&export(&session, dir.path()), "based on the other");
}

/// A single host's export, and a fleet path with one variant, are what
/// they were: no per-variant record, the one record ships, and an edit
/// keeps it.
#[test]
fn single_host_ownership_unchanged() {
    let dir = tempfile::tempdir().expect("tempdir");

    let single = host("a", WINNER, file("root", 0, 0o640));
    let json = single.to_validated_json().expect("the host writes");
    let mut session = RefineSession::new(InspectionSnapshot::load(&json).expect("loads"));
    let before = export(&session, dir.path());
    assert_eq!(
        session.snapshot_projected().ownership,
        single.ownership,
        "a single host's section is the scan's"
    );
    session
        .apply(edit("workers=5\n", None))
        .expect("the edit applies");
    assert_eq!(session.snapshot_projected().ownership, single.ownership);
    let after = export(&session, dir.path());
    assert_eq!(before.staged_mode, 0o640);
    assert_eq!(after.staged_mode, 0o640);

    let one_variant = fleet(vec![
        host("a", WINNER, file("root", 0, 0o640)),
        with_svc(host("b", WINNER, file("svc", SVC, 0o600))),
    ]);
    let section = one_variant.ownership.as_ref().expect("ownership");
    assert!(section.fleet.variants.is_empty(), "{:#?}", section.fleet);
    let mut session = RefineSession::new(one_variant.clone());
    session
        .apply(edit("workers=5\n", None))
        .expect("the edit applies");
    assert_eq!(
        session.snapshot_projected().ownership,
        one_variant.ownership,
        "an edit of a one-variant path keeps its record"
    );
}
