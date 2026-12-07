//! `policycoreutils-python-utils` on the main install line, and the tuned
//! activation in one `RUN` (containerfile simplification spec § 7.7 first
//! bullet, § 7.8, § 11.1 "SELinux").

use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::types::Disposition;
use inspectah_core::types::kernelboot::KernelBootSection;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::rpm::{PackageEntry, PackageState, RpmSection};
use inspectah_pipeline::render::containerfile::render_containerfile;

use crate::selinux_support::{SEMANAGE_NAME_LINE, SEMANAGE_PACKAGE, port_label, snapshot};

/// The one-line comment above the install `RUN` that says why the package
/// is there.
const SEMANAGE_COMMENT: &str =
    "# policycoreutils-python-utils provides semanage, which the SELinux settings below need.";

/// A bootc base of RHEL `version_id` whose packages are `packages`.
fn baseline(version_id: &str, packages: &[&str]) -> BaselineData {
    BaselineData {
        image_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .into(),
        packages: packages
            .iter()
            .map(|name| {
                (
                    (*name).to_string(),
                    BaselinePackageEntry {
                        name: (*name).into(),
                        epoch: None,
                        version: "1.0".into(),
                        release: "1".into(),
                        arch: "x86_64".into(),
                    },
                )
            })
            .collect(),
        extracted_at: "2026-12-05T00:00:00Z".into(),
        release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            id: "rhel".into(),
            version_id: version_id.into(),
            ..Default::default()
        },
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

fn package(name: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        version: "1.0".into(),
        release: "1.el9".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        disposition: Disposition::included(),
        source_repo: "appstream".into(),
        ..Default::default()
    }
}

/// What the scan knew about the base.
enum Base {
    /// RHEL 10.2: the base carries `policycoreutils-python-utils`.
    Has,
    /// RHEL 9.8: the base does not.
    Lacks,
    /// No baseline was read.
    Unknown,
}

/// What the table expects of the package.
#[derive(Debug, PartialEq)]
enum Expect {
    /// Named in no `dnf install` and not mentioned.
    Absent,
    /// Named once, in the main install `RUN`, under its comment.
    OnMainLine,
}

struct Case {
    name: &'static str,
    base: Base,
    /// Whether the SELinux settings render a `semanage` command.
    needs_semanage: bool,
    /// Whether the host adds a package, so there is a plain list.
    host_packages: bool,
    /// Whether the snapshot has an rpm section at all.
    rpm_section: bool,
    expect: Expect,
}

fn host(case: &Case) -> InspectionSnapshot {
    let ports = if case.needs_semanage {
        vec![port_label("http_port_t", "tcp", "8081")]
    } else {
        Vec::new()
    };
    let mut snap = snapshot(
        Vec::new(),
        inspectah_core::types::selinux::FcontextSource::PolicyStore,
        ports,
    );
    if case.rpm_section {
        snap.rpm = Some(RpmSection {
            packages_added: if case.host_packages {
                vec![package("httpd")]
            } else {
                Vec::new()
            },
            ..Default::default()
        });
    }
    snap.baseline = match case.base {
        Base::Has => Some(baseline("10.2", &["bash", SEMANAGE_PACKAGE])),
        Base::Lacks => Some(baseline("9.8", &["bash"])),
        Base::Unknown => None,
    };
    snap
}

/// Every `RUN` instruction of `containerfile`, continuations joined.
fn runs(containerfile: &str) -> Vec<Vec<String>> {
    let mut runs: Vec<Vec<String>> = Vec::new();
    let mut open = false;
    for line in containerfile.lines() {
        if line.starts_with("RUN ") {
            runs.push(vec![line.to_string()]);
            open = line.ends_with('\\');
        } else if open {
            runs.last_mut()
                .expect("a continuation follows a RUN")
                .push(line.to_string());
            open = line.ends_with('\\');
        }
    }
    runs
}

#[test]
fn semanage_install_line() {
    let cases = [
        Case {
            name: "base has it (RHEL 10.2)",
            base: Base::Has,
            needs_semanage: true,
            host_packages: true,
            rpm_section: true,
            expect: Expect::Absent,
        },
        Case {
            name: "base lacks it (RHEL 9.8)",
            base: Base::Lacks,
            needs_semanage: true,
            host_packages: true,
            rpm_section: true,
            expect: Expect::OnMainLine,
        },
        Case {
            name: "base unknown",
            base: Base::Unknown,
            needs_semanage: true,
            host_packages: true,
            rpm_section: true,
            expect: Expect::OnMainLine,
        },
        Case {
            name: "no semanage need",
            base: Base::Lacks,
            needs_semanage: false,
            host_packages: true,
            rpm_section: true,
            expect: Expect::Absent,
        },
        Case {
            name: "base lacks it, no host packages",
            base: Base::Lacks,
            needs_semanage: true,
            host_packages: false,
            rpm_section: true,
            expect: Expect::OnMainLine,
        },
        Case {
            name: "base lacks it, no rpm section",
            base: Base::Lacks,
            needs_semanage: true,
            host_packages: false,
            rpm_section: false,
            expect: Expect::OnMainLine,
        },
    ];
    for case in &cases {
        let cf = render_containerfile(&host(case), None, None);
        let installs: Vec<Vec<String>> = runs(&cf)
            .into_iter()
            .filter(|run| run.iter().any(|l| l.contains("dnf install")))
            .collect();
        match case.expect {
            Expect::Absent => {
                assert!(
                    !cf.contains(SEMANAGE_PACKAGE),
                    "{}: the package is named:\n{cf}",
                    case.name
                );
            }
            Expect::OnMainLine => {
                assert_eq!(
                    installs.len(),
                    1,
                    "{}: one install RUN, no second `RUN dnf install`:\n{cf}",
                    case.name
                );
                let main = &installs[0];
                assert_eq!(
                    main.iter().filter(|l| *l == SEMANAGE_NAME_LINE).count(),
                    1,
                    "{}: the package is on the main install line once:\n{cf}",
                    case.name
                );
                assert_eq!(
                    cf.matches(SEMANAGE_PACKAGE).count(),
                    2,
                    "{}: the package is named only on the install line and in its comment:\n{cf}",
                    case.name
                );
                let lines: Vec<&str> = cf.lines().collect();
                let comment = lines
                    .iter()
                    .position(|l| *l == SEMANAGE_COMMENT)
                    .unwrap_or_else(|| panic!("{}: no comment:\n{cf}", case.name));
                let run = lines
                    .iter()
                    .position(|l| *l == main[0])
                    .expect("the install RUN");
                assert!(
                    comment < run && lines[comment..run].iter().all(|l| !l.is_empty()),
                    "{}: the comment sits in the install RUN's section, above it:\n{cf}",
                    case.name
                );
                assert!(
                    !cf.contains("RUN dnf install -y policycoreutils-python-utils"),
                    "{}: the separate install RUN is gone:\n{cf}",
                    case.name
                );
            }
        }
    }
}

#[test]
fn tuned_one_run() {
    let mut snap = InspectionSnapshot::new();
    snap.kernel_boot = Some(KernelBootSection {
        tuned_active: "virtual-guest".into(),
        tuned_disposition: Disposition::included(),
        ..Default::default()
    });
    let cf = render_containerfile(&snap, None, None);
    let tuned: Vec<Vec<String>> = runs(&cf)
        .into_iter()
        .filter(|run| run.iter().any(|l| l.contains("/etc/tuned/")))
        .collect();
    assert_eq!(
        tuned,
        vec![vec![
            "RUN echo \"virtual-guest\" > /etc/tuned/active_profile \\".to_string(),
            "    && echo \"manual\" > /etc/tuned/profile_mode".to_string(),
        ]],
        "one tuned RUN with both echo commands:\n{cf}"
    );
}
