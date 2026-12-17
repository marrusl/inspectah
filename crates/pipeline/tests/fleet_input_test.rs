//! An aggregate input's snapshot (`inspectah_pipeline::fleet_input`):
//! exactly one `inspection-snapshot.json`, directly below the top
//! directory, through the shared reader.

use std::io::Write;
use std::path::{Path, PathBuf};

use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_pipeline::archive::{ArchiveError, ArchiveLimits, ArchiveViolation};
use inspectah_pipeline::fleet_input::{FleetInputError, load_snapshot};

/// What one crafted member is.
enum K {
    Dir,
    File(Vec<u8>),
    Link(&'static str),
}

/// A tarball of `members`, each name written into the header as given.
fn tarball(dir: &Path, members: &[(&str, K)]) -> PathBuf {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, kind) in members {
        let mut h = tar::Header::new_gnu();
        let data: &[u8] = match kind {
            K::Dir => {
                h.set_entry_type(tar::EntryType::Directory);
                &[]
            }
            K::File(d) => {
                h.set_entry_type(tar::EntryType::Regular);
                d
            }
            K::Link(t) => {
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_link_name(t).unwrap();
                &[]
            }
        };
        let field = &mut h.as_old_mut().name;
        field[..name.len()].copy_from_slice(name.as_bytes());
        h.set_mode(0o644);
        h.set_size(data.len() as u64);
        h.set_cksum();
        builder.append(&h, data).unwrap();
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&builder.into_inner().unwrap()).unwrap();
    let path = dir.join("input.tar.gz");
    std::fs::write(&path, gz.finish().unwrap()).unwrap();
    path
}

/// A snapshot naming `hostname`, as JSON.
fn snapshot(hostname: &str) -> Vec<u8> {
    let mut snap = InspectionSnapshot::new();
    snap.meta
        .insert("hostname".into(), serde_json::json!(hostname));
    serde_json::to_vec(&crate::own_base::with_own_base(snap)).unwrap()
}

fn violation(path: &Path) -> ArchiveViolation {
    match load_snapshot(path, &ArchiveLimits::SCAN) {
        Err(FleetInputError::Archive(ArchiveError::Violation { violation, .. })) => violation,
        other => panic!("not a violation: {other:?}"),
    }
}

#[test]
fn aggregate_snapshot_rule() {
    let dir = tempfile::tempdir().unwrap();

    // An unmanaged file of that name ahead of the real one is not taken.
    let path = tarball(
        dir.path(),
        &[
            ("T/", K::Dir),
            (
                "T/unmanaged/etc/inspection-snapshot.json",
                K::File(snapshot("decoy")),
            ),
            ("T/inspection-snapshot.json", K::File(snapshot("real"))),
        ],
    );
    let loaded = load_snapshot(&path, &ArchiveLimits::SCAN).expect("the input loads");
    assert_eq!(loaded.meta["hostname"], serde_json::json!("real"));

    // Two snapshots are refused.
    let path = tarball(
        dir.path(),
        &[
            ("T/inspection-snapshot.json", K::File(snapshot("one"))),
            ("T/inspection-snapshot.json", K::File(snapshot("two"))),
        ],
    );
    assert!(
        matches!(violation(&path), ArchiveViolation::DuplicatePath(_)),
        "{:?}",
        violation(&path)
    );

    // A snapshot that is a link or a directory is refused.
    let path = tarball(
        dir.path(),
        &[("T/inspection-snapshot.json", K::Link("/etc/passwd"))],
    );
    assert!(
        matches!(violation(&path), ArchiveViolation::LinkOutsideZones(_)),
        "{:?}",
        violation(&path)
    );
    let path = tarball(dir.path(), &[("T/inspection-snapshot.json/", K::Dir)]);
    assert!(
        matches!(violation(&path), ArchiveViolation::SnapshotNotRegular),
        "{:?}",
        violation(&path)
    );

    // A snapshot that does not parse is a parse failure, not a refusal.
    let path = tarball(
        dir.path(),
        &[("T/inspection-snapshot.json", K::File(b"{".to_vec()))],
    );
    assert!(
        matches!(
            load_snapshot(&path, &ArchiveLimits::SCAN),
            Err(FleetInputError::Parse(_))
        ),
        "a parse failure"
    );
}

/// A snapshot that loads but was not compared with a base is refused with
/// the load's own typed refusal, which the aggregate command stops on.
#[test]
fn an_input_not_compared_with_a_base_is_refused() {
    use inspectah_core::snapshot::{SnapshotRefusal, SnapshotRefusalKind};
    let dir = tempfile::tempdir().unwrap();
    let mut snap = InspectionSnapshot::new();
    snap.meta
        .insert("hostname".into(), serde_json::json!("bare"));
    let mut payload = serde_json::to_value(&snap).unwrap();
    payload.as_object_mut().unwrap().remove("baseline");
    let path = tarball(
        dir.path(),
        &[(
            "T/inspection-snapshot.json",
            K::File(serde_json::to_vec(&payload).unwrap()),
        )],
    );
    match load_snapshot(&path, &ArchiveLimits::SCAN) {
        Err(FleetInputError::Refused(refusal)) => assert_eq!(
            refusal,
            SnapshotRefusal::Refused(SnapshotRefusalKind::SnapshotWithoutBaseline)
        ),
        other => panic!("not refused: {other:?}"),
    }
}
