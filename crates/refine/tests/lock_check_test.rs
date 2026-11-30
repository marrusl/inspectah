//! Refine applies the snapshot's locks and decides no default (spec
//! § 4.2, § 9.1): the lock check at load, resume and export, refusals of
//! ops on a locked row, cascades and batches that skip one, and a load
//! that changes no disposition.

use crate::helpers::{make_snap_with_repos, scanned};
use inspectah_core::defaults::reasons::LockReason;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};
use inspectah_core::types::rpm::{InstalledGroup, PackageEntry, PackageState, RepoFile};
use inspectah_core::types::units::{
    CarriedUnit, PresetDefault, SystemdDropIn, UnitFragment, UnitName, UnitSection, UnitState,
    UnitStateChange, UnitSubject,
};
use inspectah_pipeline::defaults::{LockViolation, LockedRow};
use inspectah_refine::normalize::load_for_refine;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ContentHash, ItemId, RefineError, RefinementOp, TimelineEntry};

const OWN_REPO: &str = "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:owner:inspectah.repo";
const OWN_REPO_CONTENT: &str = "[copr:copr.fedorainfracloud.org:owner:inspectah]\nname=x\n";
const PLATFORM_PKG: &str = "grub2-efi-aa64-cdboot";
const INCOMPATIBLE: &str = "packagekit.service";
const ORDINARY_UNIT: &str = "httpd.service";
const DROP_IN: &str = "/etc/systemd/system/httpd.service.d/override.conf";

fn carried(name: &str) -> CarriedUnit {
    let name = UnitName::try_from(name.to_string()).unwrap();
    let fragment = UnitFragment::Vendor {
        file: name.clone(),
        owning_package: None,
    };
    CarriedUnit::try_from(UnitSubject::new(name, fragment).unwrap()).unwrap()
}

fn enabled_row(name: &str) -> UnitStateChange {
    UnitStateChange::new(
        carried(name),
        UnitState::Enabled,
        Some(PresetDefault::Disable),
    )
    .unwrap()
}

/// A scanned snapshot with a row for each name-keyed lock rule: an
/// anaconda platform package, an enabling state row of an incompatible
/// service, and inspectah's own repo as a config row and as a repo file.
/// The scan's defaults lock each.
fn locked_snapshot() -> InspectionSnapshot {
    let mut snap = make_snap_with_repos();
    let rpm = snap.rpm.as_mut().unwrap();
    rpm.packages_added.push(PackageEntry {
        name: PLATFORM_PKG.into(),
        arch: "aarch64".into(),
        state: PackageState::Added,
        source_repo: "anaconda".into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    rpm.repo_files.push(RepoFile {
        path: OWN_REPO.into(),
        content: OWN_REPO_CONTENT.into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: vec![
            ConfigFileEntry {
                path: OWN_REPO.into(),
                content: OWN_REPO_CONTENT.into(),
                kind: ConfigFileKind::Unowned,
                disposition: Disposition::included(),
                ..Default::default()
            },
            ConfigFileEntry {
                path: "/etc/httpd/conf/httpd.conf".into(),
                content: "Listen 80\n".into(),
                kind: ConfigFileKind::RpmOwnedModified,
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
    });
    snap.units = Some(UnitSection {
        state_changes: vec![enabled_row(INCOMPATIBLE), enabled_row(ORDINARY_UNIT)],
        drop_ins: vec![SystemdDropIn {
            unit: ORDINARY_UNIT.into(),
            path: DROP_IN.into(),
            content: "[Service]\nNice=5\n".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    // The repo keys are placeholders, which the loader refuses as keys.
    rpm_mut(&mut snap).gpg_keys.clear();
    let snap = scanned(snap);
    assert!(platform(&snap).disposition.is_locked(), "fixture: platform");
    assert!(unit(&snap, INCOMPATIBLE).disposition.is_locked(), "fixture");
    snap
}

fn rpm_mut(snap: &mut InspectionSnapshot) -> &mut inspectah_core::types::rpm::RpmSection {
    snap.rpm.as_mut().unwrap()
}

fn platform(snap: &InspectionSnapshot) -> &PackageEntry {
    snap.rpm
        .as_ref()
        .unwrap()
        .packages_added
        .iter()
        .find(|p| p.name == PLATFORM_PKG)
        .unwrap()
}

fn unit<'a>(snap: &'a InspectionSnapshot, name: &str) -> &'a UnitStateChange {
    snap.units
        .as_ref()
        .unwrap()
        .state_changes
        .iter()
        .find(|s| s.unit().name().as_str() == name)
        .unwrap()
}

fn own_repo_config(snap: &mut InspectionSnapshot) -> &mut ConfigFileEntry {
    snap.config
        .as_mut()
        .unwrap()
        .files
        .iter_mut()
        .find(|f| f.path == OWN_REPO)
        .unwrap()
}

fn locked(reason: LockReason) -> Disposition {
    Disposition::Locked { reason }
}

/// Write `snap` as a refine tarball's `inspection-snapshot.json`.
fn write_tarball(path: &std::path::Path, snap: &InspectionSnapshot) {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    let json = serde_json::to_string(snap).unwrap();
    let gz = GzEncoder::new(std::fs::File::create(path).unwrap(), Compression::default());
    let mut tar = tar::Builder::new(gz);
    let mut header = tar::Header::new_gnu();
    header.set_path("inspection-snapshot.json").unwrap();
    header.set_size(json.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append(&header, json.as_bytes()).unwrap();
    tar.finish().unwrap();
}

/// Write a session file for `tarball` holding `timeline`, all active.
fn write_session(tarball: &std::path::Path, timeline: Vec<TimelineEntry>) {
    use inspectah_refine::autosave::{SessionState, compute_tarball_hash, session_file_path};
    let state = SessionState {
        schema_version: 3,
        tarball_path: tarball.to_path_buf(),
        tarball_hash: compute_tarball_hash(tarball).unwrap(),
        cursor: timeline.len(),
        timeline,
        saved_at: "0s".into(),
    };
    std::fs::write(
        session_file_path(tarball),
        serde_json::to_string(&state).unwrap(),
    )
    .unwrap();
}

fn exclude_httpd() -> RefinementOp {
    RefinementOp::SetInclude {
        item_id: ItemId::Package {
            name: "httpd".into(),
            arch: "x86_64".into(),
        },
        include: false,
    }
}

/// Every contradiction of the lock rules is refused at load, at resume
/// and before an export, naming the row; the scanned snapshot itself is
/// the positive control. The fleet's path-wide and identity checks have
/// no lock to check until the fleet pass writes one.
#[test]
fn check_locks_refuses_each_contradiction() {
    type Mutate = fn(&mut InspectionSnapshot);
    let cases: Vec<(&str, Mutate, LockViolation)> = vec![
        (
            "an incompatible service's enabling row offers a decision",
            |s| {
                let row = s
                    .units
                    .as_mut()
                    .unwrap()
                    .state_changes
                    .iter_mut()
                    .find(|r| r.unit().name().as_str() == INCOMPATIBLE)
                    .unwrap();
                row.disposition = Disposition::included();
            },
            LockViolation::NotLocked {
                item: LockedRow::Unit {
                    unit: INCOMPATIBLE.into(),
                },
            },
        ),
        (
            // Each own-repo case has one row at the path: with both, core's
            // loader already refuses a pair that is not locked alike.
            "inspectah's own repo, as a config row, offers a decision",
            |s| {
                rpm_mut(s).repo_files.retain(|f| f.path != OWN_REPO);
                own_repo_config(s).disposition = Disposition::excluded();
            },
            LockViolation::NotLocked {
                item: LockedRow::Config {
                    path: OWN_REPO.into(),
                },
            },
        ),
        (
            "inspectah's own repo file offers a decision",
            |s| {
                let config = s.config.as_mut().unwrap();
                config.files.retain(|f| f.path != OWN_REPO);
                let rpm = s.rpm.as_mut().unwrap();
                let file = rpm.repo_files.iter_mut().find(|f| f.path == OWN_REPO);
                file.unwrap().disposition = Disposition::excluded();
            },
            LockViolation::NotLocked {
                item: LockedRow::RepoFile {
                    path: OWN_REPO.into(),
                },
            },
        ),
        (
            "an anaconda platform package offers a decision",
            |s| {
                let rpm = s.rpm.as_mut().unwrap();
                let pkg = rpm
                    .packages_added
                    .iter_mut()
                    .find(|p| p.name == PLATFORM_PKG);
                pkg.unwrap().disposition = Disposition::excluded();
            },
            LockViolation::NotLocked {
                item: LockedRow::Package {
                    name: PLATFORM_PKG.into(),
                    arch: "aarch64".into(),
                },
            },
        ),
        (
            "an incompatible service's enabling row is informational",
            |s| {
                let row = s
                    .units
                    .as_mut()
                    .unwrap()
                    .state_changes
                    .iter_mut()
                    .find(|r| r.unit().name().as_str() == INCOMPATIBLE)
                    .unwrap();
                row.disposition = Disposition::informational();
            },
            LockViolation::NotLocked {
                item: LockedRow::Unit {
                    unit: INCOMPATIBLE.into(),
                },
            },
        ),
        (
            "inspectah's own repo, as a captured config row, is informational",
            |s| {
                rpm_mut(s).repo_files.retain(|f| f.path != OWN_REPO);
                own_repo_config(s).disposition = Disposition::informational();
            },
            LockViolation::NotLocked {
                item: LockedRow::Config {
                    path: OWN_REPO.into(),
                },
            },
        ),
        (
            "inspectah's own repo file is informational",
            |s| {
                let config = s.config.as_mut().unwrap();
                config.files.retain(|f| f.path != OWN_REPO);
                let rpm = s.rpm.as_mut().unwrap();
                let file = rpm.repo_files.iter_mut().find(|f| f.path == OWN_REPO);
                file.unwrap().disposition = Disposition::informational();
            },
            LockViolation::NotLocked {
                item: LockedRow::RepoFile {
                    path: OWN_REPO.into(),
                },
            },
        ),
        (
            "an anaconda platform package is informational",
            |s| {
                let rpm = s.rpm.as_mut().unwrap();
                let pkg = rpm
                    .packages_added
                    .iter_mut()
                    .find(|p| p.name == PLATFORM_PKG);
                pkg.unwrap().disposition = Disposition::informational();
            },
            LockViolation::NotLocked {
                item: LockedRow::Package {
                    name: PLATFORM_PKG.into(),
                    arch: "aarch64".into(),
                },
            },
        ),
        (
            "an ordinary package is locked",
            |s| {
                let rpm = s.rpm.as_mut().unwrap();
                let pkg = rpm.packages_added.iter_mut().find(|p| p.name == "httpd");
                pkg.unwrap().disposition = locked(LockReason::InstallerPlatform);
            },
            LockViolation::LockedWithoutRule {
                item: LockedRow::Package {
                    name: "httpd".into(),
                    arch: "x86_64".into(),
                },
            },
        ),
        (
            "a disabling row of an incompatible service is locked",
            |s| {
                let units = s.units.as_mut().unwrap();
                units.state_changes[0] = UnitStateChange::new(
                    carried(INCOMPATIBLE),
                    UnitState::Disabled,
                    Some(PresetDefault::Enable),
                )
                .unwrap();
                units.state_changes[0].disposition = locked(LockReason::IncompatibleService);
            },
            LockViolation::LockedWithoutRule {
                item: LockedRow::Unit {
                    unit: INCOMPATIBLE.into(),
                },
            },
        ),
        (
            "inspectah's own repo is locked with another rule's reason",
            |s| {
                rpm_mut(s).repo_files.retain(|f| f.path != OWN_REPO);
                own_repo_config(s).disposition = locked(LockReason::IncompatibleService);
            },
            LockViolation::LockedWithoutRule {
                item: LockedRow::Config {
                    path: OWN_REPO.into(),
                },
            },
        ),
        (
            "a drop-in is locked, where no rule locks a row",
            |s| {
                s.units.as_mut().unwrap().drop_ins[0].disposition =
                    locked(LockReason::IncompatibleService);
            },
            LockViolation::LockedWithoutRule {
                item: LockedRow::Other {
                    pointer: "/units/drop_ins/0".into(),
                },
            },
        ),
    ];

    // Positive control: what the scan wrote loads, resumes and exports.
    let good = locked_snapshot();
    // So does a config row at inspectah's own repo path whose content was
    // not captured: it has nothing to ship, and the rule does not lock it.
    let mut uncaptured = good.clone();
    rpm_mut(&mut uncaptured)
        .repo_files
        .retain(|f| f.path != OWN_REPO);
    let row = own_repo_config(&mut uncaptured);
    row.content = String::new();
    row.disposition = Disposition::Informational {
        advisory: Some(inspectah_core::types::ReportAdvisory::new(
            inspectah_core::types::AdvisoryType::ContentNotCaptured,
            "permission denied",
        )),
    };
    load_for_refine(&serde_json::to_string(&uncaptured).unwrap())
        .expect("an uncaptured own-repo row needs no lock");
    let session = RefineSession::new(uncaptured);
    session
        .export_plan(session.generation())
        .expect("an uncaptured own-repo row exports");
    let json = serde_json::to_string(&good).unwrap();
    load_for_refine(&json).expect("the scan's locks load");
    let session = RefineSession::new(good.clone());
    session.export_plan(session.generation()).expect("exports");
    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("good.tar.gz");
    write_tarball(&tarball, &good);
    write_session(&tarball, vec![TimelineEntry::Op(exclude_httpd())]);
    RefineSession::resume_from(&tarball)
        .expect("the scan's locks resume")
        .expect("the session file exists");

    for (name, mutate, expected) in cases {
        let mut snap = good.clone();
        mutate(&mut snap);

        let json = serde_json::to_string(&snap).unwrap();
        match load_for_refine(&json) {
            Err(RefineError::LocksContradicted(v)) => assert_eq!(v, expected, "load: {name}"),
            other => panic!("load: {name}: expected a lock refusal, got {other:?}"),
        }

        let session = RefineSession::new(snap.clone());
        match session.export_plan(session.generation()) {
            Err(RefineError::LocksContradicted(v)) => assert_eq!(v, expected, "export: {name}"),
            Err(other) => panic!("export: {name}: expected a lock refusal, got {other}"),
            Ok(_) => panic!("export: {name}: expected a lock refusal"),
        }

        let tarball = dir.path().join("bad.tar.gz");
        write_tarball(&tarball, &snap);
        write_session(&tarball, vec![TimelineEntry::Op(exclude_httpd())]);
        match RefineSession::resume_from(&tarball) {
            Err(RefineError::LocksContradicted(v)) => assert_eq!(v, expected, "resume: {name}"),
            Err(other) => panic!("resume: {name}: expected a lock refusal, got {other}"),
            Ok(_) => panic!("resume: {name}: expected a lock refusal"),
        }
    }
}

/// Each op on a locked row is refused with `RowLocked`, naming the row,
/// and records nothing: `SetInclude` either way and the three variant
/// ops. Here the locked row is inspectah's own repo as a config row.
#[test]
fn every_op_on_the_own_repo_row_is_refused() {
    let snap = locked_snapshot();
    let item_id = ItemId::Config {
        path: OWN_REPO.into(),
    };
    let hash = ContentHash::from_content(OWN_REPO_CONTENT.as_bytes());
    let ops = [
        RefinementOp::SetInclude {
            item_id: item_id.clone(),
            include: true,
        },
        RefinementOp::SetInclude {
            item_id: item_id.clone(),
            include: false,
        },
        RefinementOp::SelectVariant {
            item_id: item_id.clone(),
            target: hash.clone(),
        },
        RefinementOp::EditVariant {
            item_id: item_id.clone(),
            content: "[other]\n".into(),
            based_on: None,
        },
        RefinementOp::DiscardVariant {
            item_id: item_id.clone(),
            variant: hash,
        },
    ];
    for op in ops {
        let mut session = RefineSession::new(snap.clone());
        match session.apply(op.clone()) {
            Err(RefineError::RowLocked(id)) => assert_eq!(id, item_id, "{op:?}"),
            other => panic!("{op:?}: expected RowLocked, got {other:?}"),
        }
        assert_eq!(session.timeline_len(), 0, "{op:?} recorded nothing");
        assert_eq!(session.generation(), 0, "{op:?} changed nothing");
    }
}

/// A batch drops the ops on a locked row and records the rest; a group
/// switch and a repo cascade move every decided member and leave a
/// locked one as it is.
#[test]
fn batch_and_cascades_skip_locked_rows() {
    const LOCKED_PKG: &str = "epel-locked";
    let mut snap = make_snap_with_repos();
    let rpm = snap.rpm.as_mut().unwrap();
    rpm.packages_added.push(PackageEntry {
        name: LOCKED_PKG.into(),
        arch: "noarch".into(),
        state: PackageState::Added,
        source_repo: "epel".into(),
        disposition: locked(LockReason::InstallerPlatform),
        ..Default::default()
    });
    rpm.installed_groups = Some(vec![InstalledGroup {
        name: "tools".into(),
        members: vec!["epel-release".into(), LOCKED_PKG.into()],
        optional_installed: Vec::new(),
    }]);
    let pkg = |name: &str| ItemId::Package {
        name: name.into(),
        arch: "noarch".into(),
    };
    let disposition_of = |s: &RefineSession, name: &str| {
        s.snapshot_projected()
            .rpm
            .unwrap()
            .packages_added
            .into_iter()
            .find(|p| p.name == name)
            .unwrap()
            .disposition
    };

    // A batch: the locked row's op is dropped, the other recorded.
    let mut session = RefineSession::new(snap.clone());
    session
        .apply_batch(vec![
            RefinementOp::SetInclude {
                item_id: pkg(LOCKED_PKG),
                include: false,
            },
            RefinementOp::SetInclude {
                item_id: pkg("epel-release"),
                include: false,
            },
        ])
        .expect("the batch applies");
    assert_eq!(session.timeline_len(), 1, "one step");
    let recorded: Vec<RefinementOp> = session.ops_history().into_iter().map(|a| a.op).collect();
    assert_eq!(
        recorded,
        vec![RefinementOp::SetInclude {
            item_id: pkg("epel-release"),
            include: false,
        }],
        "only the decided row's op is recorded"
    );
    assert!(!disposition_of(&session, "epel-release").is_included());
    assert!(disposition_of(&session, LOCKED_PKG).is_locked());

    // A group switch and a repo cascade, each way.
    for item_id in [
        ItemId::Group {
            name: "tools".into(),
        },
        ItemId::Repo {
            path: "epel".into(),
        },
    ] {
        let mut session = RefineSession::new(snap.clone());
        for include in [false, true] {
            session
                .apply(RefinementOp::SetInclude {
                    item_id: item_id.clone(),
                    include,
                })
                .unwrap_or_else(|e| panic!("{item_id:?} {include}: {e}"));
            assert_eq!(
                disposition_of(&session, "epel-release").is_included(),
                include,
                "{item_id:?} moves the decided member"
            );
            assert_eq!(
                disposition_of(&session, LOCKED_PKG),
                locked(LockReason::InstallerPlatform),
                "{item_id:?} leaves the locked member"
            );
        }
    }
}

/// A saved timeline whose second entry is an op on a locked row does not
/// resume: replay stops there, and the refusal names the entry and the
/// row. A batch holding such an op stops it the same way.
#[test]
fn replay_stops_at_refused_op_and_names_it() {
    let snap = locked_snapshot();
    let dir = tempfile::tempdir().unwrap();
    let tarball = dir.path().join("t.tar.gz");
    write_tarball(&tarball, &snap);
    let locked_unit = ItemId::Unit {
        unit: UnitName::try_from(INCOMPATIBLE.to_string()).unwrap(),
    };
    let on_locked = RefinementOp::SetInclude {
        item_id: locked_unit.clone(),
        include: false,
    };
    for second in [
        TimelineEntry::Op(on_locked.clone()),
        TimelineEntry::Batch {
            ops: vec![exclude_httpd(), on_locked.clone()],
        },
    ] {
        write_session(
            &tarball,
            vec![TimelineEntry::Op(exclude_httpd()), second.clone()],
        );
        match RefineSession::resume_from(&tarball) {
            Err(RefineError::ReplayRefused { entry, item_id }) => {
                assert_eq!(entry, 2, "{second:?}: the second entry, counted from one");
                assert_eq!(item_id, locked_unit, "{second:?}");
            }
            Err(other) => panic!("{second:?}: expected ReplayRefused, got {other}"),
            Ok(_) => panic!("{second:?}: a refused op must not resume"),
        }
    }
}

/// Every disposition of a scanned single-host snapshot, original and
/// projected, is the scan's after `RefineSession::new`: refine writes no
/// default on a single host.
#[test]
fn single_host_load_changes_no_disposition() {
    fn dispositions(snap: &InspectionSnapshot) -> Vec<(String, serde_json::Value)> {
        fn walk(v: &serde_json::Value, at: String, out: &mut Vec<(String, serde_json::Value)>) {
            match v {
                serde_json::Value::Object(map) => {
                    for (k, field) in map {
                        if k == "disposition" || k.ends_with("_disposition") {
                            out.push((format!("{at}/{k}"), field.clone()));
                        }
                        walk(field, format!("{at}/{k}"), out);
                    }
                }
                serde_json::Value::Array(items) => {
                    for (i, item) in items.iter().enumerate() {
                        walk(item, format!("{at}/{i}"), out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(
            &serde_json::to_value(snap).unwrap(),
            String::new(),
            &mut out,
        );
        out
    }

    let mut repos = make_snap_with_repos();
    // A package with no repo the export carries, and one not on a leaf.
    let rpm = repos.rpm.as_mut().unwrap();
    rpm.packages_added.push(PackageEntry {
        name: "local-tool".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: String::new(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    rpm.leaf_packages = Some(vec!["httpd.x86_64".into()]);
    for snap in [locked_snapshot(), scanned(repos)] {
        let before = dispositions(&snap);
        assert!(
            before
                .iter()
                .any(|(_, d)| d["kind"] == "locked" || d.get("reason").is_some()),
            "fixture: the scan wrote a lock or a default with a reason"
        );
        let session = RefineSession::new(snap);
        assert_eq!(dispositions(session.snapshot()), before, "original");
        assert_eq!(
            dispositions(&session.snapshot_projected()),
            before,
            "projection with no op"
        );
    }
}

/// Refine and the web layer call neither default pass, nor name one: the
/// scan and the aggregate command decide, and refine applies edits.
#[test]
fn refine_and_web_name_neither_pass() {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let mut offenders = Vec::new();
    for root in [crates.join("refine/src"), crates.join("web/src")] {
        assert!(root.is_dir(), "{}", root.display());
        for entry in walkdir::WalkDir::new(&root) {
            let entry = entry.unwrap();
            if entry.path().extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(entry.path()).unwrap();
            for (n, line) in text.lines().enumerate() {
                if line.contains("decide_host") || line.contains("decide_fleet") {
                    offenders.push(format!("{}:{}", entry.path().display(), n + 1));
                }
            }
        }
    }
    assert!(offenders.is_empty(), "named a default pass: {offenders:?}");
}
