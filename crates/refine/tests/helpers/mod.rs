use inspectah_core::baseline::BaselineData;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};
use inspectah_refine::types::TimelineEntry;

/// `snap` as the scan writes it: with the scan's defaults
/// (`decide_host`), which refine reads and never recomputes on a single
/// host.
pub fn scanned(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    inspectah_pipeline::defaults::decide_host(&mut snap);
    snap
}

fn empty_baseline() -> BaselineData {
    BaselineData {
        image_digest: "sha256:test".into(),
        packages: std::collections::HashMap::new(),
        extracted_at: "2026-05-17T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

pub fn make_snap_with_repos() -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.baseline = Some(empty_baseline());
    snap.rpm = Some(RpmSection {
        packages_added: vec![
            PackageEntry {
                name: "httpd".into(),
                arch: "x86_64".into(),
                state: PackageState::Added,
                source_repo: "appstream".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            PackageEntry {
                name: "epel-release".into(),
                arch: "noarch".into(),
                state: PackageState::Added,
                source_repo: "epel".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        repo_files: vec![
            RepoFile {
                path: "/etc/yum.repos.d/centos.repo".into(),
                content: "[baseos]\nname=CentOS BaseOS\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-centosofficial\n\n[appstream]\nname=CentOS AppStream\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-centosofficial\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            RepoFile {
                path: "/etc/yum.repos.d/epel.repo".into(),
                content: "[epel]\nname=EPEL 9\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9\n".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        gpg_keys: vec![
            RepoFile {
                path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-centosofficial".into(),
                content: "key-data".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
            RepoFile {
                path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-EPEL-9".into(),
                content: "key-data".into(),
                disposition: Disposition::included(),
                ..Default::default()
            },
        ],
        baseline_package_names: Some(vec![]),
        ..Default::default()
    });
    snap
}

pub fn make_snap_with_multi_section_third_party() -> InspectionSnapshot {
    let mut snap = make_snap_with_repos();
    let rpm = snap.rpm.as_mut().unwrap();
    rpm.repo_files.push(RepoFile {
        path: "/etc/yum.repos.d/custom-multi.repo".into(),
        content: "[custom-a]\nname=Custom A\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-custom\n\n[custom-b]\nname=Custom B\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-custom\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    rpm.gpg_keys.push(RepoFile {
        path: "/etc/pki/rpm-gpg/RPM-GPG-KEY-custom".into(),
        content: "key-data".into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    rpm.packages_added.push(PackageEntry {
        name: "pkg-a".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: "custom-a".into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    rpm.packages_added.push(PackageEntry {
        name: "pkg-b".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: "custom-b".into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    snap
}

/// Write `snap` as a refine tarball's `inspection-snapshot.json`.
pub fn write_tarball(path: &std::path::Path, snap: &InspectionSnapshot) {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    let json = serde_json::to_string(&crate::own_base::with_own_base(snap.clone())).unwrap();
    let gz = GzEncoder::new(std::fs::File::create(path).unwrap(), Compression::default());
    let mut tar = tar::Builder::new(gz);
    let mut header = tar::Header::new_gnu();
    header.set_path("host/inspection-snapshot.json").unwrap();
    header.set_size(json.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append(&header, json.as_bytes()).unwrap();
    tar.finish().unwrap();
}

/// Write a session file for `tarball` holding `timeline`, all active.
pub fn write_session(tarball: &std::path::Path, timeline: Vec<TimelineEntry>) {
    let cursor = timeline.len();
    write_session_at(tarball, timeline, cursor);
}

/// Write a session file for `tarball` holding `timeline` with its cursor
/// at `cursor`: the entries from `cursor` on are the redo tail.
pub fn write_session_at(tarball: &std::path::Path, timeline: Vec<TimelineEntry>, cursor: usize) {
    use inspectah_refine::autosave::{SessionState, compute_tarball_hash, session_file_path};
    let state = SessionState {
        schema_version: 3,
        tarball_path: tarball.to_path_buf(),
        tarball_hash: compute_tarball_hash(tarball).unwrap(),
        cursor,
        timeline,
        saved_at: "0s".into(),
    };
    std::fs::write(
        session_file_path(tarball),
        serde_json::to_string(&state).unwrap(),
    )
    .unwrap();
}
