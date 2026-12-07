//! A package something included depends on is in the image, whatever its
//! own disposition, unless the base image provides what it is needed for:
//! dnf installs it with the package that needs it. So the unit it owns is
//! enabled on both export paths, plain although no install line names it,
//! when refine leaves it excluded by its non-leaf default
//! and when the operator excludes it outright. Only when nothing included
//! pulls it in is the unit omitted.

use std::collections::HashMap;

use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
use inspectah_core::types::units::{PresetDefault, UnitSection, UnitState, UnitStateChange};
use inspectah_pipeline::render;
use inspectah_refine::session::RefineSession;
use inspectah_refine::types::{ItemId, RefinementOp};

const UNIT: &str = "cockpit.socket";
/// The enable, plain although `cockpit-ws` is present only as a
/// dependency.
const ENABLED: &str = "RUN systemctl enable -- cockpit.socket";
const OMITTED: &str = "# Omitted: cockpit.socket (package 'cockpit-ws' is not carried: not user-installed on the source host, and nothing this image installs needs it)";

fn package(name: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        version: "1".into(),
        release: "1.el9".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        source_repo: "appstream".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

/// The leaf `cockpit` and its dependency `cockpit-ws`, which owns
/// `cockpit.socket`, as the scan writes them. The baseline ships neither,
/// so the classifier puts both in Site and the scan's defaults exclude the
/// non-leaf one (`installed_with`).
fn snapshot() -> InspectionSnapshot {
    let mut packages = HashMap::new();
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
    let mut snap = InspectionSnapshot::new();
    snap.rpm = Some(RpmSection {
        packages_added: vec![package("cockpit"), package("cockpit-ws")],
        leaf_packages: Some(vec!["cockpit.x86_64".into()]),
        auto_packages: Some(vec!["cockpit-ws.x86_64".into()]),
        leaf_dep_tree: serde_json::json!({ "cockpit.x86_64": ["cockpit-ws.x86_64"] }),
        // `cockpit` requires `cockpit-ws`, its one provider, as the
        // collector records it.
        dep_closures: Some(
            [
                (
                    "cockpit.x86_64".to_owned(),
                    vec!["cockpit-ws.x86_64".to_owned()],
                ),
                ("cockpit-ws.x86_64".to_owned(), Vec::new()),
            ]
            .into_iter()
            .collect(),
        ),
        dep_alternatives: Some(Default::default()),
        ..Default::default()
    });
    snap.baseline = Some(BaselineData {
        image_digest: "sha256:test".into(),
        packages,
        extracted_at: "2026-11-08T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    });
    snap.units = Some(UnitSection {
        state_changes: vec![
            UnitStateChange::new(
                test_carried_unit(
                    UNIT.to_owned().try_into().unwrap(),
                    Some("cockpit-ws".into()),
                ),
                UnitState::Enabled,
                Some(PresetDefault::Disable),
            )
            .unwrap(),
        ],
        inventory: vec![],
        drop_ins: vec![],
        mount_findings: Vec::new(),
        manual_links: Vec::new(),
        undetermined_installs: Vec::new(),
        default_target: None,
        enabled_on_any_host: Vec::new(),
    });
    inspectah_pipeline::defaults::decide_host(&mut snap);
    snap
}

fn scan_containerfile(snap: &InspectionSnapshot) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    render::render_all(snap, &RenderContext { target: None }, dir.path()).expect("render");
    std::fs::read_to_string(dir.path().join("Containerfile")).expect("read")
}

fn export_containerfile(session: &RefineSession) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let tarball = dir.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    let file = std::fs::File::open(&tarball).expect("open tarball");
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

fn set_include(session: &mut RefineSession, name: &str, include: bool) {
    session
        .apply(RefinementOp::SetInclude {
            item_id: ItemId::Package {
                name: name.into(),
                arch: "x86_64".into(),
            },
            include,
            acknowledged: false,
        })
        .unwrap_or_else(|e| panic!("{name} can be toggled: {e:?}"));
}

fn cockpit_ws_included(session: &RefineSession) -> bool {
    session
        .snapshot_projected()
        .rpm
        .expect("rpm section")
        .packages_added
        .iter()
        .find(|p| p.name == "cockpit-ws")
        .expect("cockpit-ws")
        .disposition
        .is_included()
}

#[test]
fn a_dependency_of_an_included_leaf_keeps_its_unit_on_both_paths() {
    let scan = scan_containerfile(&snapshot());
    assert!(
        scan.lines().any(|l| l.contains(ENABLED)),
        "scan tarball:\n{scan}"
    );

    let session = RefineSession::new(snapshot());
    assert!(
        !cockpit_ws_included(&session),
        "the scan starts the non-leaf dependency excluded, so this case is the default one"
    );
    let refine = export_containerfile(&session);
    assert!(
        refine.lines().any(|l| l.contains(ENABLED)) && !refine.contains(OMITTED),
        "unchanged refine export:\n{refine}"
    );
}

#[test]
fn an_explicitly_excluded_dependency_of_an_included_leaf_keeps_its_unit() {
    let mut session = RefineSession::new(snapshot());
    set_include(&mut session, "cockpit-ws", true);
    set_include(&mut session, "cockpit-ws", false);
    let refine = export_containerfile(&session);
    assert!(
        refine.lines().any(|l| l.contains(ENABLED)) && !refine.contains(OMITTED),
        "dnf installs cockpit-ws with cockpit, so its unit stays:\n{refine}"
    );
}

#[test]
fn a_dependency_whose_parent_is_excluded_too_loses_its_unit() {
    let mut session = RefineSession::new(snapshot());
    set_include(&mut session, "cockpit", false);
    let refine = export_containerfile(&session);
    assert!(
        refine.contains(OMITTED) && !refine.lines().any(|l| l.contains(ENABLED)),
        "nothing included pulls cockpit-ws in:\n{refine}"
    );
}

#[test]
fn an_excluded_parent_omits_the_dependency_unit_alike_on_both_paths() {
    let mut scan_snap = snapshot();
    let cockpit = scan_snap
        .rpm
        .as_mut()
        .expect("rpm section")
        .packages_added
        .iter_mut()
        .find(|p| p.name == "cockpit")
        .expect("cockpit");
    cockpit.disposition = cockpit.disposition.with_edit(false);
    let scan = scan_containerfile(&scan_snap);

    let mut session = RefineSession::new(snapshot());
    set_include(&mut session, "cockpit", false);
    let refine = export_containerfile(&session);

    let omitted = |containerfile: &str| -> Vec<String> {
        containerfile
            .lines()
            .filter(|l| l.starts_with("# Omitted:"))
            .map(str::to_string)
            .collect()
    };
    assert_eq!(
        omitted(&scan),
        vec![OMITTED.to_string()],
        "scan tarball:\n{scan}"
    );
    assert_eq!(omitted(&refine), omitted(&scan), "refine export:\n{refine}");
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
