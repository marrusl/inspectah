//! A package installed from a repo the host has disabled, whose `.repo`
//! file the export carries, is not of unknown origin. Refine's repo-less
//! trust gate leaves it at the classifier's default, so an export made
//! with no changes installs it the way the scan tarball does: from that
//! repo, with `--enablerepo`.

use crate::helpers::scanned;
use std::collections::BTreeMap;

use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};
use inspectah_core::types::units::{PresetDefault, UnitSection, UnitState, UnitStateChange};
use inspectah_pipeline::render;
use inspectah_pipeline::render::containerfile::render_containerfile;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, RefinementOp};

const REPO_ID: &str = "epel-cisco-openh264";
const REPO_PATH: &str = "/etc/yum.repos.d/fedora-cisco-openh264.repo";
const DISABLED_WITH_SOURCE: &str = "[epel-cisco-openh264]\n\
     name=openh264\n\
     metalink=https://example.invalid/metalink\n\
     enabled=0\n";
const DISABLED_NO_SOURCE: &str = "[epel-cisco-openh264]\nname=openh264\nenabled=0\n";
const ENABLEREPO: &str = "--enablerepo=epel-cisco-openh264";
const INSTALL_LINE: &str = "    openh264 \\";

/// A baseline that does not contain `openh264`, so the classifier puts the
/// package in Site and, with no leaf data, includes it.
fn baseline() -> BaselineData {
    let mut packages = BTreeMap::new();
    packages.insert(
        "bash.x86_64".to_string(),
        BaselinePackageEntry {
            name: "bash".into(),
            epoch: Some("0".into()),
            version: "5.2".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
        },
    );
    BaselineData {
        image_digest: "sha256:test".into(),
        packages,
        extracted_at: "2026-11-08T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

/// A scan-shaped snapshot: `openh264` recorded from `source_repo`, marked
/// repo-less by the scan, included as the collector leaves it.
fn snapshot(source_repo: &str, repo_file: Option<(&str, bool)>) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![PackageEntry {
            name: "openh264".into(),
            version: "2.4.1".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: source_repo.into(),
            disposition: Disposition::included(),
            repoless_annotation: format!(
                "No repo source: repo '{source_repo}' not in enabled repos, manual resolution needed"
            ),
            ..Default::default()
        }],
        repo_files: repo_file
            .map(|(content, included)| {
                vec![RepoFile {
                    path: REPO_PATH.into(),
                    content: content.into(),
                    is_default_repo: false,
                    disposition: Disposition::from_bool(included),
                    aggregate: None,
                    gpgkey_references: Default::default(),
                    shipped_by_base: None,
                    verified_base_owner: None,
                    redaction_changed: Default::default(),
                    rejected: None,
                    variant_selection: Default::default(),
                }]
            })
            .unwrap_or_default(),
        ..Default::default()
    });
    snap.baseline = baseline();
    snap
}

fn openh264_included(session: &RefineSession) -> bool {
    session
        .snapshot_projected()
        .rpm
        .expect("rpm section")
        .packages_added
        .iter()
        .find(|p| p.name == "openh264")
        .expect("openh264")
        .disposition
        .is_included()
}

/// The gate exempts exactly the packages the export can install from their
/// own repo; everything else stays behind it.
#[test]
fn the_trust_gate_exempts_only_a_shipped_disabled_repo() {
    let cases = [
        (
            "disabled repo shipped with a source",
            snapshot(REPO_ID, Some((DISABLED_WITH_SOURCE, true))),
            true,
        ),
        (
            "@commandline",
            snapshot("@commandline", Some((DISABLED_WITH_SOURCE, true))),
            false,
        ),
        ("repo file absent", snapshot(REPO_ID, None), false),
        (
            "repo file excluded",
            snapshot(REPO_ID, Some((DISABLED_WITH_SOURCE, false))),
            false,
        ),
        (
            "disabled section with no source",
            snapshot(REPO_ID, Some((DISABLED_NO_SOURCE, true))),
            false,
        ),
        (
            "deleted repo: the file names a different repo",
            snapshot("internal-tools", Some((DISABLED_WITH_SOURCE, true))),
            false,
        ),
    ];
    for (name, snap, expected) in cases {
        let session = RefineSession::new(scanned(snap));
        assert_eq!(openh264_included(&session), expected, "{name}");
    }
}

/// The scan tarball and a refine export with no changes render this
/// package the same way. Scoped to the package: the other known
/// differences between the two paths are tracked separately.
#[test]
fn scan_tarball_and_unchanged_refine_export_agree_on_the_package() {
    let snap = snapshot(REPO_ID, Some((DISABLED_WITH_SOURCE, true)));
    let about_the_package = |containerfile: &str| -> Vec<String> {
        containerfile
            .lines()
            .filter(|l| l.contains("openh264") || l.contains("disabled on the source host"))
            .map(str::to_string)
            .collect()
    };

    let scan_dir = tempfile::tempdir().expect("tempdir");
    render::render_all(
        &scanned(snap.clone()),
        &RenderContext { target: None },
        scan_dir.path(),
    )
    .expect("render");
    let scan = std::fs::read_to_string(scan_dir.path().join("Containerfile")).expect("read");

    let session = RefineSession::new(scanned(snap));
    let export_dir = tempfile::tempdir().expect("tempdir");
    let tarball = export_dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    let refine = extract_containerfile(&tarball);

    let scan_lines = about_the_package(&scan);
    assert!(
        scan_lines.iter().any(|l| l.contains(ENABLEREPO)),
        "the scan tarball installs it from its repo:\n{scan}"
    );
    assert_eq!(
        scan_lines,
        about_the_package(&refine),
        "scan:\n{scan}\nrefine:\n{refine}"
    );
}

/// Render a snapshot the way the scan tarball does, and return its
/// Containerfile.
fn scan_containerfile(snap: &InspectionSnapshot) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    render::render_all(snap, &RenderContext { target: None }, dir.path()).expect("render");
    std::fs::read_to_string(dir.path().join("Containerfile")).expect("read")
}

/// Export a session and return the export's Containerfile.
fn export_containerfile(session: &RefineSession) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let tarball = dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    extract_containerfile(&tarball)
}

/// With leaf data, the leaf `gst-openh264` installs from its disabled
/// repo, and so does its dependency `openh264`: a dependency of an included
/// package is named in the disabled-repo install whatever its disposition.
/// The scan tarball includes the dependency; refine excludes it by default
/// and must still name it.
/// Both must render the same lines, including the unit each package owns,
/// and when refine excludes the leaf too, nothing installs and neither
/// unit is enabled.
#[test]
fn a_non_leaf_disabled_repo_package_renders_the_same_on_both_paths() {
    const LEAF: &str = "gst-openh264";
    const UNIT: &str = "openh264-helper.service";
    const DEP_UNIT: &str = "openh264-dep.service";
    let mut snap = snapshot(REPO_ID, Some((DISABLED_WITH_SOURCE, true)));
    {
        let rpm = snap.rpm.as_mut().expect("rpm section");
        let mut leaf = rpm.packages_added[0].clone();
        leaf.name = LEAF.into();
        rpm.packages_added.push(leaf);
        rpm.leaf_packages = Some(vec![format!("{LEAF}.x86_64")]);
        rpm.leaf_dep_tree = serde_json::json!({ "gst-openh264.x86_64": ["openh264.x86_64"] });
    }
    let unit = |name: &str, owner: &str| {
        UnitStateChange::new(
            test_carried_unit(name.to_owned().try_into().unwrap(), Some(owner.into())),
            UnitState::Enabled,
            Some(PresetDefault::Disable),
        )
        .unwrap()
    };
    snap.units = Some(UnitSection {
        // The dependency owns a unit too. dnf installs it with the leaf,
        // so its unit is enabled although refine excludes it by default.
        state_changes: vec![unit(UNIT, LEAF), unit(DEP_UNIT, "openh264")],
        inventory: vec![],
        drop_ins: vec![],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });
    let about_the_packages = |containerfile: &str| -> Vec<String> {
        containerfile
            .lines()
            .filter(|l| {
                l.contains("openh264")
                    || l.contains("disabled on the source host")
                    || l.contains(UNIT)
            })
            .map(str::to_string)
            .collect()
    };

    let scan = scan_containerfile(&scanned(snap.clone()));
    assert!(
        scan.lines().any(|l| l == "    gst-openh264 \\"),
        "the leaf installs:\n{scan}"
    );
    assert!(
        scan.lines().any(|l| l == INSTALL_LINE),
        "the dependency installs from its repo too:\n{scan}"
    );
    assert!(
        !scan.contains("# MANUAL: openh264"),
        "and it is not offered for upload:\n{scan}"
    );

    let mut session = RefineSession::new(scanned(snap));
    let refine = export_containerfile(&session);
    assert_eq!(
        about_the_packages(&scan),
        about_the_packages(&refine),
        "scan:\n{scan}\nrefine:\n{refine}"
    );
    for (u, whose) in [(UNIT, "the leaf's"), (DEP_UNIT, "the dependency's")] {
        for (path, containerfile) in [("scan", &scan), ("refine", &refine)] {
            assert!(
                containerfile
                    .lines()
                    .any(|l| l.contains(u) && !l.starts_with('#')),
                "{path}: {whose} unit is enabled:\n{containerfile}"
            );
        }
    }

    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: LEAF.into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .expect("the leaf can be excluded");
    let excluded = export_containerfile(&session);
    assert!(
        !excluded.contains(ENABLEREPO),
        "nothing installs from the repo:\n{excluded}"
    );
    for u in [UNIT, DEP_UNIT] {
        assert!(
            !excluded
                .lines()
                .any(|l| l.contains(u) && !l.starts_with('#')),
            "no unit of an uninstalled package is enabled ({u}):\n{excluded}"
        );
    }
}

/// A disabled-repo dependency of an included leaf from an enabled repo:
/// the leaf's own transaction does not enable the disabled repo, so the
/// dependency is named in the disabled-repo install, which runs first. Both
/// export paths render it the same way, although refine excludes the
/// non-leaf dependency by default. With the leaf excluded, nothing pulls
/// the dependency in and it is not named.
#[test]
fn a_disabled_repo_dependency_of_an_enabled_repo_leaf_installs_from_its_repo() {
    const LEAF: &str = "vlc";
    let mut snap = snapshot(REPO_ID, Some((DISABLED_WITH_SOURCE, true)));
    {
        let rpm = snap.rpm.as_mut().expect("rpm section");
        rpm.packages_added.push(PackageEntry {
            name: LEAF.into(),
            version: "3.0".into(),
            release: "1.el9".into(),
            arch: "x86_64".into(),
            state: PackageState::Added,
            source_repo: "appstream".into(),
            disposition: Disposition::included(),
            ..Default::default()
        });
        rpm.leaf_packages = Some(vec![format!("{LEAF}.x86_64")]);
        rpm.leaf_dep_tree = serde_json::json!({ "vlc.x86_64": ["openh264.x86_64"] });
    }
    let about_the_packages = |containerfile: &str| -> Vec<String> {
        containerfile
            .lines()
            .filter(|l| {
                l.contains("openh264")
                    || l.contains("disabled on the source host")
                    || l.contains("    vlc")
            })
            .map(str::to_string)
            .collect()
    };

    let scan = scan_containerfile(&scanned(snap.clone()));
    let flagged = scan
        .find(&format!("RUN dnf install -y {ENABLEREPO}"))
        .unwrap_or_else(|| panic!("the disabled repo's transaction:\n{scan}"));
    let named = scan
        .find(INSTALL_LINE)
        .unwrap_or_else(|| panic!("the dependency is named:\n{scan}"));
    let leaf = scan
        .find("    vlc \\")
        .unwrap_or_else(|| panic!("the leaf installs:\n{scan}"));
    assert!(
        flagged < named && named < leaf,
        "the dependency is in the flagged transaction, before the leaf's:\n{scan}"
    );

    let mut session = RefineSession::new(scanned(snap));
    assert!(
        !openh264_included(&session),
        "refine starts the non-leaf dependency excluded"
    );
    let refine = export_containerfile(&session);
    assert_eq!(
        about_the_packages(&scan),
        about_the_packages(&refine),
        "scan:\n{scan}\nrefine:\n{refine}"
    );

    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: LEAF.into(),
                arch: "x86_64".into(),
            },
            include: false,
            acknowledged: false,
        })
        .expect("the leaf can be excluded");
    let excluded = export_containerfile(&session);
    assert!(
        !excluded.contains(ENABLEREPO) && !excluded.lines().any(|l| l == INSTALL_LINE),
        "nothing pulls the dependency in:\n{excluded}"
    );
}

/// A host-disabled repo that owns a file the export carries has a
/// carriage-only switch: excluding it drops the file and leaves its
/// packages alone. The package, still included, falls back to the
/// repo-less block: no flag and no plain install, so the build does not
/// fail on it.
#[test]
fn a_repo_file_excluded_after_the_gate_falls_back_to_repoless() {
    let mut session = RefineSession::new(scanned(snapshot(
        REPO_ID,
        Some((DISABLED_WITH_SOURCE, true)),
    )));
    assert!(openh264_included(&session), "the gate let it through");
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Repo {
                path: REPO_ID.into(),
            },
            include: false,
            acknowledged: false,
        })
        .expect("a disabled repo's carriage-only switch drops its file");
    assert!(
        openh264_included(&session),
        "a carriage-only switch never moves members"
    );

    let projected = session.snapshot_projected();
    assert!(
        projected
            .rpm
            .as_ref()
            .expect("rpm section")
            .repo_files
            .iter()
            .all(|f| !f.disposition.is_included()),
        "the repo file is excluded"
    );
    let containerfile = render_containerfile(&projected, None, None);

    assert!(
        !containerfile.contains("--enablerepo"),
        "no flag for a repo the export no longer carries:\n{containerfile}"
    );
    assert!(
        !containerfile.lines().any(|l| l == INSTALL_LINE),
        "no install by name, which would fail with `Unable to find a match`:\n{containerfile}"
    );
    assert!(
        containerfile.contains("# MANUAL: openh264"),
        "the repo-less block carries it:\n{containerfile}"
    );
}

/// The Containerfile inside an export tarball.
fn extract_containerfile(tarball: &std::path::Path) -> String {
    let file = std::fs::File::open(tarball).expect("open tarball");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("entry");
        let path = entry.path().expect("path").to_string_lossy().to_string();
        if path.ends_with("/Containerfile") || path == "Containerfile" {
            let mut content = String::new();
            std::io::Read::read_to_string(&mut entry, &mut content).expect("read");
            return content;
        }
    }
    panic!("no Containerfile in the export tarball");
}

/// A carried unit from the vendor directory, owned as given.
fn test_carried_unit(
    name: inspectah_core::types::units::UnitName,
    owning_package: Option<String>,
) -> inspectah_core::types::units::CarriedUnit {
    use inspectah_core::types::units::{CarriedUnit, UnitFragment, UnitSubject};
    let fragment = UnitFragment::Vendor {
        file: name.clone(),
        owning_package,
    };
    CarriedUnit::try_from(UnitSubject::new(name, fragment).expect("file is the unit"))
        .expect("a test unit is carried")
}

/// The trust gate reads which repo files the export stages, and staging
/// depends on config dispositions, so refine settles config and repo-file
/// defaults before package defaults. Here an orphaned config entry under
/// `<repo path>/` would make the stager withhold the repo file as a
/// conflict, but its own default excludes it, so the repo file ships and
/// the package keeps its default and installs from its repo. The control
/// includes the entry, so the conflict stands and the gate excludes the
/// package.
#[test]
fn the_trust_gate_reads_the_config_defaults_refine_settles() {
    use inspectah_core::types::config::{ConfigFileEntry, ConfigFileKind, ConfigSection};

    for (what, kind, installs) in [
        (
            "an orphaned entry, excluded by default",
            ConfigFileKind::Orphaned,
            true,
        ),
        (
            "an unowned entry, included by default",
            ConfigFileKind::Unowned,
            false,
        ),
    ] {
        let mut snap = snapshot(REPO_ID, Some((DISABLED_WITH_SOURCE, true)));
        snap.config = Some(ConfigSection {
            withheld: Vec::new(),
            files: vec![ConfigFileEntry {
                path: format!("{REPO_PATH}/stray"),
                content: "x\n".into(),
                kind,
                disposition: Disposition::included(),
                ..Default::default()
            }],
        });
        let session = RefineSession::new(scanned(snap));
        assert_eq!(openh264_included(&session), installs, "{what}: disposition");
        let containerfile = export_containerfile(&session);
        assert_eq!(
            containerfile.lines().any(|l| l.contains(ENABLEREPO)),
            installs,
            "{what}: --enablerepo\n{containerfile}"
        );
        assert_eq!(
            containerfile.lines().any(|l| l == INSTALL_LINE),
            installs,
            "{what}: install line\n{containerfile}"
        );
    }
}

/// Whether the view lists `openh264` with its repo-less annotation, which
/// is what gives the row its upload button in the UI.
fn openh264_row_offers_upload(session: &RefineSession) -> bool {
    session
        .view()
        .packages
        .iter()
        .find(|p| p.entry.name == "openh264")
        .is_some_and(|p| !p.entry.repoless_annotation.is_empty())
}

/// A repo-less package from a repo the host disables, which the export
/// cannot install from that repo, gets a row as an `@commandline` package
/// does, leaf or not: the upload route accepts an RPM for it, and without
/// a row the operator has no button to send one from, nor a way to see or
/// include it. The row stays once an upload is staged, so the upload can
/// be removed. The repo's count no longer reports it as not listed.
#[test]
fn a_repoless_disabled_repo_package_has_a_row_that_takes_an_upload() {
    let cases = [
        ("repo file absent", snapshot(REPO_ID, None)),
        (
            "repo file excluded",
            snapshot(REPO_ID, Some((DISABLED_WITH_SOURCE, false))),
        ),
        (
            "disabled section with no source",
            snapshot(REPO_ID, Some((DISABLED_NO_SOURCE, true))),
        ),
    ];
    let repo = inspectah_core::types::repo::RepoId::new(REPO_ID);
    for (name, snap) in cases {
        for leaf in [None, Some(true), Some(false)] {
            let mut snap = snap.clone();
            if let Some(is_leaf) = leaf {
                snap.rpm.as_mut().expect("rpm section").leaf_packages = Some(if is_leaf {
                    vec!["openh264.x86_64".into()]
                } else {
                    vec![]
                });
            }
            let case = format!("{name}, leaf {leaf:?}");
            let tmp = tempfile::tempdir().expect("tempdir");
            let mut session = RefineSession::new(scanned(snap));
            session.set_upload_dir(tmp.path().join("uploads"));
            session.ensure_upload_dir().expect("upload dir");

            assert!(!openh264_included(&session), "{case}: behind the gate");
            assert!(openh264_row_offers_upload(&session), "{case}: no row");
            let counts = session.repo_effective(&repo);
            assert_eq!(counts.listed, counts.member_count, "{case}");

            let rpm = openh264_rpm();
            let filename = rpm.filename();
            let matched = session
                .match_uploaded_rpm(&filename, &rpm.identity())
                .expect("the header agrees with the filename")
                .unwrap_or_else(|| panic!("{case}: the upload route takes it"));
            let dest = session.upload_dir_canon().expect("canon").join(&filename);
            std::fs::write(&dest, rpm.bytes()).expect("stage");
            session.set_uploaded(&matched.name, &matched.arch, dest, None);
            assert!(
                openh264_row_offers_upload(&session),
                "{case}: the row went away once uploaded"
            );
        }
    }
}

/// The row is for packages that take an upload. A dependency the export
/// installs from its shipped disabled repo is not one, and stays out of
/// the list like any other dependency nothing included pulls in.
#[test]
fn a_disabled_repo_dependency_installed_from_its_repo_stays_unlisted() {
    let mut snap = snapshot(REPO_ID, Some((DISABLED_WITH_SOURCE, true)));
    snap.rpm.as_mut().expect("rpm section").leaf_packages = Some(vec![]);
    let session = RefineSession::new(scanned(snap));
    assert!(!openh264_row_offers_upload(&session));
}

/// The `openh264` build the upload tests stage.
fn openh264_rpm() -> inspectah_core::test_support::rpm::TestRpm {
    inspectah_core::test_support::rpm::TestRpm::new("openh264", "2.4.1", "1.el9", "x86_64")
}

/// Stage `openh264`'s RPM in `session`'s upload directory and record it,
/// as the upload route does.
fn stage_openh264_upload(session: &mut RefineSession) {
    let rpm = openh264_rpm();
    let filename = rpm.filename();
    let matched = session
        .match_uploaded_rpm(&filename, &rpm.identity())
        .expect("the header agrees with the filename")
        .expect("the upload route takes it");
    let dest = session.upload_dir_canon().expect("canon").join(&filename);
    std::fs::write(&dest, rpm.bytes()).expect("stage");
    session.set_uploaded(&matched.name, &matched.arch, dest, None);
}

/// `openh264`'s route in `session`'s projection, with no upload proved.
fn openh264_route_is_lost(session: &RefineSession) -> bool {
    use inspectah_core::types::verified_upload::VerifiedUploads;
    use inspectah_pipeline::render::repoless::{InstallRepos, PackageRoute, route_for};
    let projected = session.snapshot_projected();
    let rpm = projected.rpm.as_ref().expect("rpm section");
    let repos = InstallRepos::of(&projected, &VerifiedUploads::new());
    let pkg = rpm
        .packages_added
        .iter()
        .find(|p| p.name == "openh264")
        .expect("openh264");
    matches!(route_for(rpm, &repos, pkg), PackageRoute::LostRepo(_))
}

/// A disabled repo whose source redaction removed is lost: the scrubbed
/// text says nothing about what the host read, so the repo-less package
/// routes to the lost repo rather than as plain repo-less. The upload
/// route still takes its RPM, so it gets the row and button the other
/// repo-less packages have, as a non-leaf dependency too.
#[test]
fn a_repoless_package_on_a_redacted_lost_repo_has_a_row_that_takes_an_upload() {
    let mut snap = snapshot(REPO_ID, Some((DISABLED_NO_SOURCE, true)));
    let rpm = snap.rpm.as_mut().expect("rpm section");
    rpm.repo_files[0]
        .redaction_changed
        .insert(inspectah_core::types::repo::SectionId::new(REPO_ID));
    rpm.leaf_packages = Some(vec![]);
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut session = RefineSession::new(scanned(snap));
    session.set_upload_dir(tmp.path().join("uploads"));
    session.ensure_upload_dir().expect("upload dir");

    assert!(openh264_route_is_lost(&session), "the repo is lost");
    assert!(!openh264_included(&session), "excluded by default");
    assert!(openh264_row_offers_upload(&session), "no row");
    let repo = inspectah_core::types::repo::RepoId::new(REPO_ID);
    let counts = session.repo_effective(&repo);
    assert_eq!(counts.listed, counts.member_count);

    stage_openh264_upload(&mut session);
    assert!(
        openh264_row_offers_upload(&session),
        "the row went away once uploaded"
    );
}

/// The row is for packages with a repo-less annotation. A package the
/// host's dnf installed by name from an enabled repo whose file the export
/// drops is lost too, but nothing annotates it while it stays excluded:
/// a dependency nothing included pulls in, it stays unlisted.
#[test]
fn an_unannotated_dependency_on_a_lost_repo_stays_unlisted() {
    const ENABLED_WITH_SOURCE: &str = "[epel-cisco-openh264]\n\
         name=openh264\n\
         metalink=https://example.invalid/metalink\n\
         enabled=1\n";
    let mut snap = snapshot(REPO_ID, Some((ENABLED_WITH_SOURCE, false)));
    let rpm = snap.rpm.as_mut().expect("rpm section");
    rpm.packages_added[0].repoless_annotation = String::new();
    rpm.leaf_packages = Some(vec![]);
    let session = RefineSession::new(scanned(snap));

    assert!(openh264_route_is_lost(&session), "the repo is lost");
    assert!(!openh264_included(&session), "excluded by default");
    assert!(
        session
            .view()
            .packages
            .iter()
            .all(|p| p.entry.name != "openh264"),
        "no row"
    );
}

/// Once an upload is proved, the route is the upload, and the row stays
/// for an included non-leaf package whose inclusion the operator did not
/// change in this session: reopened from an export that includes it, the
/// view has no other reason to list it.
#[test]
fn an_included_repoless_dependency_keeps_its_row_once_uploaded() {
    let mut snap = snapshot(REPO_ID, None);
    snap.rpm.as_mut().expect("rpm section").leaf_packages = Some(vec![]);
    let mut first = RefineSession::new(scanned(snap));
    first
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: "openh264".into(),
                arch: "x86_64".into(),
            },
            include: true,
            acknowledged: true,
        })
        .expect("the package can be included");
    let exported = first
        .export_plan(first.generation())
        .expect("the generation matches")
        .projected()
        .clone();

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut session = RefineSession::new(exported);
    session.set_upload_dir(tmp.path().join("uploads"));
    session.ensure_upload_dir().expect("upload dir");
    assert!(openh264_included(&session), "reopened included");

    stage_openh264_upload(&mut session);
    assert!(
        openh264_row_offers_upload(&session),
        "the row went away once the upload was proved"
    );
}
