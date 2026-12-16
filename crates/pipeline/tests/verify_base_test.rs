//! `verify-base.sh` and the directory links it replaces (containerfile
//! simplification spec § 7.2, § 7.5, § 11.1 "Links").
//!
//! Each case renders the export the way `inspectah scan` does
//! ([`render_all`]), so the Containerfile's configuration `COPY` lines come
//! from the materialized tree, then reads the staged files and the
//! Containerfile.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use inspectah_core::baseline::{BasePath, BaselineData};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::aggregate::AggregateSnapshotMeta;
use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
use inspectah_core::types::containers::{ContainerSection, QuadletUnit};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, OwnershipSection, PathRecord};
use inspectah_core::types::rpm::{PackageEntry, PackageState, RepoFile, RpmSection};
use inspectah_core::types::verified_upload::VerifiedUploads;
use inspectah_pipeline::render::render_all;
use inspectah_pipeline::render::verify_base::{VERIFY_BASE, VerifyBase};
use tempfile::TempDir;

const COPY_VERIFY_BASE: &str = "COPY verify-base.sh /tmp/verify-base.sh";

/// A RHEL 10.2 base whose `paths` hold `paths`.
fn baseline(paths: &[(&str, BasePath)]) -> BaselineData {
    BaselineData {
        image_digest: "sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870"
            .into(),
        packages: Default::default(),
        extracted_at: "2026-12-05T00:00:00Z".into(),
        release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            id: "rhel".into(),
            version_id: "10.2".into(),
            pretty_name: "Red Hat Enterprise Linux 10.2 (Coughlan)".into(),
            ..Default::default()
        },
        accounts: Default::default(),
        paths: paths
            .iter()
            .map(|(path, entry)| (Destination::new(path).expect("a path"), entry.clone()))
            .collect::<BTreeMap<_, _>>(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

fn directory() -> BasePath {
    BasePath::Directory {
        mode: Mode::new(0o755).expect("a mode"),
        uid: 0,
        gid: 0,
    }
}

fn config_file(path: &str) -> ConfigFileEntry {
    ConfigFileEntry {
        path: path.into(),
        category: ConfigCategory::Other,
        content: "key = value\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    }
}

fn package(name: &str) -> PackageEntry {
    PackageEntry {
        name: name.into(),
        version: "1.0".into(),
        release: "1.el10".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        disposition: Disposition::included(),
        source_repo: "appstream".into(),
        ..Default::default()
    }
}

/// A host with `files` carried as configuration, `httpd` added, and a
/// base whose paths are `paths`.
fn host(files: &[&str], paths: &[(&str, BasePath)]) -> InspectionSnapshot {
    let mut snap = InspectionSnapshot::new();
    snap.meta.insert("hostname".into(), "gateb-a".into());
    snap.config = Some(ConfigSection {
        withheld: Vec::new(),
        files: files.iter().map(|path| config_file(path)).collect(),
    });
    snap.rpm = Some(RpmSection {
        packages_added: vec![package("httpd")],
        ..Default::default()
    });
    snap.baseline = Some(baseline(paths));
    snap
}

/// The export `inspectah scan` writes for `snap`.
fn export(snap: &InspectionSnapshot) -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    render_all(snap, &RenderContext { target: None }, dir.path()).expect("render");
    dir
}

fn containerfile(out: &Path) -> String {
    std::fs::read_to_string(out.join("Containerfile")).expect("the Containerfile")
}

fn listed(snap: &InspectionSnapshot) -> Vec<String> {
    VerifyBase::from_snapshot(snap, &VerifiedUploads::new())
        .expect("a baseline")
        .written_directories
        .into_iter()
        .collect()
}

/// A carried file under a directory the base holds as a link is left out
/// of the staged tree, and one FIXME names the link, its target and where
/// the files are in the build context (§ 7.5).
#[test]
fn base_link_subtree_left_out_with_fixme() {
    let snap = host(
        &["/etc/foo/a.conf", "/etc/other.conf"],
        &[
            ("/etc", directory()),
            (
                "/etc/foo",
                BasePath::DirectoryLink {
                    target: "/usr/share/foo".into(),
                },
            ),
        ],
    );
    let out = export(&snap);
    assert!(
        !out.path().join("config/etc/foo").exists(),
        "nothing under the link is staged"
    );
    assert!(out.path().join("config/etc/other.conf").exists());
    assert!(
        out.path().join("base-links/etc/foo/a.conf").exists(),
        "the file is in the build context, outside the copied tree"
    );
    let containerfile = containerfile(out.path());
    let fixmes: Vec<&str> = containerfile
        .lines()
        .filter(|l| l.starts_with("# FIXME:") && l.contains("/etc/foo"))
        .collect();
    assert_eq!(fixmes.len(), 1, "{containerfile}");
    for part in ["/etc/foo ", "/usr/share/foo", "base-links/etc/foo/"] {
        assert!(fixmes[0].contains(part), "{part:?} in {}", fixmes[0]);
    }
    assert!(
        !listed(&snap).iter().any(|d| d.starts_with("/etc/foo")),
        "{:?}",
        listed(&snap)
    );
}

/// `snap` with an included quadlet unit `app.container`, read from
/// `/etc/containers/systemd/`, recorded at `0600`.
fn with_quadlet(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    const QUADLET: &str = "/etc/containers/systemd/app.container";
    snap.containers = Some(ContainerSection {
        quadlet_units: vec![QuadletUnit {
            path: QUADLET.into(),
            name: "app.container".into(),
            content: "[Container]\nImage=registry.example.com/app:1\n".into(),
            image: "registry.example.com/app:1".into(),
            disposition: Disposition::included(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let root = AccountRef::Named {
        name: AccountName::parse("root").expect("a name"),
        id: 0,
    };
    let mut ownership = OwnershipSection::default();
    ownership.paths.insert(
        Destination::new(QUADLET).expect("a path"),
        PathRecord::File {
            host: Ownership::Recorded {
                owner: root.clone(),
                group: root,
                mode: Mode::new(0o600).expect("a mode"),
            },
            clamp: None,
        },
    );
    snap.ownership = Some(ownership);
    snap
}

/// The FIXME lines that name `link`.
fn fixmes_naming(containerfile: &str, link: &str) -> Vec<String> {
    containerfile
        .lines()
        .filter(|l| l.starts_with("# FIXME:") && l.contains(&format!("{link} ")))
        .map(str::to_owned)
        .collect()
}

/// A quadlet unit under a directory the base holds as a link is withheld
/// like any carried file there (§ 7.5): not in `quadlet/`, kept under
/// `base-links/` at its recorded mode, named by the link's FIXME, with no
/// `COPY quadlet/` and nothing of it on the script's list. The Container
/// Workloads header does not count it, and the audit lists it with the
/// reason.
#[test]
fn quadlet_under_base_link_withheld() {
    let snap = with_quadlet(host(
        &["/etc/other.conf"],
        &[
            ("/etc", directory()),
            (
                "/etc/containers/systemd",
                BasePath::DirectoryLink {
                    target: "/usr/share/containers/systemd".into(),
                },
            ),
        ],
    ));
    let out = export(&snap);
    assert!(
        !out.path().join("quadlet/app.container").exists(),
        "the unit is not in the copied quadlet tree"
    );
    let kept = out
        .path()
        .join("base-links/etc/containers/systemd/app.container");
    let mode = std::fs::metadata(&kept)
        .expect("the unit is kept under base-links/")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o600, "staged at {mode:o}");

    let containerfile = containerfile(out.path());
    assert!(
        !containerfile
            .lines()
            .any(|l| l.starts_with("COPY quadlet/")),
        "{containerfile}"
    );
    let fixmes = fixmes_naming(&containerfile, "/etc/containers/systemd");
    assert_eq!(fixmes.len(), 1, "{containerfile}");
    for part in [
        "/usr/share/containers/systemd",
        "base-links/etc/containers/systemd/",
    ] {
        assert!(fixmes[0].contains(part), "{part:?} in {}", fixmes[0]);
    }
    assert!(
        !listed(&snap)
            .iter()
            .any(|d| d.starts_with("/etc/containers")),
        "{:?}",
        listed(&snap)
    );
    assert!(
        containerfile
            .lines()
            .any(|l| l == "# === Container Workloads (0) ==="),
        "the header counts only staged units: {containerfile}"
    );

    let audit = std::fs::read_to_string(out.path().join("audit-report.md")).expect("the audit");
    let listed_in_audit: Vec<&str> = audit
        .lines()
        .filter(|l| l.contains("/etc/containers/systemd/app.container"))
        .collect();
    assert_eq!(listed_in_audit.len(), 1, "{audit}");
    for part in ["/usr/share/containers/systemd", "base-links/", "not copied"] {
        assert!(
            listed_in_audit[0].contains(part),
            "{part:?} in {}",
            listed_in_audit[0]
        );
    }
}

/// `secrets-review.md` says the image carries a quadlet unit only when the
/// export stages it: the unit under a base link is withheld, so a finding
/// in it is not described as carried; with no link it is.
#[test]
fn secrets_review_counts_only_staged_quadlets() {
    use inspectah_core::types::redaction::{DetectionMethod, RedactionFinding, RedactionKind};
    const CARRIED: &str = "Carried in the image with placeholders in place";
    let with_finding = |linked: bool| {
        let mut paths = vec![("/etc", directory())];
        if linked {
            paths.push((
                "/etc/containers/systemd",
                BasePath::DirectoryLink {
                    target: "/usr/share/containers/systemd".into(),
                },
            ));
        }
        let mut snap = with_quadlet(host(&["/etc/other.conf"], &paths));
        snap.redactions = vec![RedactionFinding {
            path: "/etc/containers/systemd/app.container".into(),
            source: "file".into(),
            kind: RedactionKind::Inline,
            pattern: "password".into(),
            remediation: "supply at deploy time".into(),
            line: Some(2),
            replacement: Some("REDACTED_PASSWORD_1".into()),
            detection_method: DetectionMethod::Pattern,
            confidence: None,
            finding_kind: None,
        }];
        inspectah_pipeline::render::secrets::render_secrets_review(&snap)
    };
    let withheld = with_finding(true);
    assert!(
        !withheld.contains(CARRIED),
        "a withheld unit is not carried:\n{withheld}"
    );
    let copied = with_finding(false);
    assert!(
        copied.contains(CARRIED),
        "a staged unit is carried:\n{copied}"
    );
}

/// A link above the quadlet directory that also holds a carried
/// configuration file is named once, and both files are kept under it.
#[test]
fn quadlet_and_config_under_one_base_link_named_once() {
    let snap = with_quadlet(host(
        &["/etc/containers/registries.conf"],
        &[
            ("/etc", directory()),
            (
                "/etc/containers",
                BasePath::DirectoryLink {
                    target: "/usr/share/containers".into(),
                },
            ),
        ],
    ));
    let out = export(&snap);
    for kept in [
        "base-links/etc/containers/registries.conf",
        "base-links/etc/containers/systemd/app.container",
    ] {
        assert!(out.path().join(kept).exists(), "{kept} is kept");
    }
    assert!(!out.path().join("quadlet").exists());
    let containerfile = containerfile(out.path());
    assert!(
        !containerfile
            .lines()
            .any(|l| l.starts_with("COPY quadlet/")),
        "{containerfile}"
    );
    assert_eq!(
        fixmes_naming(&containerfile, "/etc/containers").len(),
        1,
        "{containerfile}"
    );
}

/// The link target is the base's text, whatever it points at: a top-level
/// link such as `/srv -> var/srv` is named as recorded (decision 4).
#[test]
fn base_link_target_named_as_recorded() {
    let snap = host(
        &["/srv/app/site.conf"],
        &[(
            "/srv",
            BasePath::DirectoryLink {
                target: "var/srv".into(),
            },
        )],
    );
    let out = export(&snap);
    assert!(!out.path().join("config/srv").exists());
    let containerfile = containerfile(out.path());
    assert!(
        containerfile
            .lines()
            .any(|l| l.starts_with("# FIXME: /srv ") && l.contains(" var/srv ")),
        "{containerfile}"
    );
}

/// A real directory in the base renders no line of its own: only its
/// `COPY` names it, and `verify-base.sh` lists it with its ancestors.
#[test]
fn real_directory_listed_not_guarded() {
    let snap = host(
        &["/etc/myapp/app.conf"],
        &[("/etc", directory()), ("/etc/myapp", directory())],
    );
    let out = export(&snap);
    let containerfile = containerfile(out.path());
    let mentions: Vec<&str> = containerfile
        .lines()
        .filter(|l| l.contains("/etc/myapp"))
        .collect();
    assert!(mentions.is_empty(), "{mentions:?}\n{containerfile}");
    assert!(
        containerfile.lines().any(|l| l == "COPY config/etc/ /etc/"),
        "{containerfile}"
    );
    assert!(!containerfile.contains("[ ! -L"), "{containerfile}");
    let dirs = listed(&snap);
    assert!(dirs.contains(&"/etc/myapp".to_string()), "{dirs:?}");
    let script = std::fs::read_to_string(out.path().join(VERIFY_BASE)).expect("the script");
    assert!(script.contains("\n    /etc/myapp\n"), "{script}");
}

/// `written_directories` holds each directory a later `COPY` writes into,
/// with every ancestor below its carried root (`link_checked`'s walk):
/// `/etc` itself is the base's and is not listed.
#[test]
fn written_directories_walk_to_the_carried_root() {
    let snap = host(&["/etc/myapp/conf.d/app.conf"], &[]);
    assert_eq!(listed(&snap), ["/etc/myapp", "/etc/myapp/conf.d"]);
}

/// The repository `COPY` before the install gets no check of its own: a
/// repository directory is on the list only because the configuration
/// `COPY` of `/etc` writes into it again (§ 7.2 check 1).
#[test]
fn repo_dirs_listed_only_when_later_copy_writes() {
    let mut snap = host(&["/opt/app/app.conf"], &[]);
    snap.rpm.as_mut().expect("rpm").repo_files.push(RepoFile {
        path: "/etc/yum.repos.d/site.repo".into(),
        content: "[site]\nbaseurl=https://repo.example.com/\n".into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    let out = export(&snap);
    let containerfile = containerfile(out.path());
    assert!(
        containerfile
            .lines()
            .any(|l| l == "COPY config/etc/yum.repos.d/ /etc/yum.repos.d/"),
        "{containerfile}"
    );
    // The materialized tree holds `etc/`, so the configuration COPY writes
    // the repository directory a second time, after the install.
    assert!(
        containerfile.lines().any(|l| l == "COPY config/etc/ /etc/"),
        "{containerfile}"
    );
    let dirs = listed(&snap);
    assert!(dirs.contains(&"/etc/yum.repos.d".to_string()), "{dirs:?}");
    assert!(dirs.contains(&"/opt/app".to_string()), "{dirs:?}");
}

/// `snap` with `/etc/myapp` recorded `0700 root:root`: nothing in the
/// image creates it, so the install `RUN` makes it after the call.
fn with_private_dir(mut snap: InspectionSnapshot) -> InspectionSnapshot {
    let root = AccountRef::Named {
        name: AccountName::parse("root").expect("a name"),
        id: 0,
    };
    let mut ownership = snap.ownership.take().unwrap_or_default();
    ownership.paths.insert(
        Destination::new("/etc/myapp").expect("a path"),
        PathRecord::Directory {
            host: Ownership::Recorded {
                owner: root.clone(),
                group: root,
                mode: Mode::new(0o700).expect("a mode"),
            },
            clamp: None,
        },
    );
    snap.ownership = Some(ownership);
    snap
}

/// The install `RUN` runs the call after the whole cleanup and before
/// every directory command it ends with (spec § 7.2, § 7.4 Rendered), and
/// the line before the `RUN` copies the script in.
#[test]
fn verify_base_call_ends_install_run() {
    let snap = with_private_dir(host(&["/etc/myapp/app.conf"], &[]));
    let out = export(&snap);
    let containerfile = containerfile(out.path());
    let lines: Vec<&str> = containerfile.lines().collect();
    let run = lines
        .iter()
        .position(|l| l.starts_with("RUN dnf install -y"))
        .expect("an install RUN");
    assert_eq!(lines[run - 1], COPY_VERIFY_BASE, "{containerfile}");
    let end = (run..lines.len())
        .find(|&i| !lines[i].ends_with('\\'))
        .expect("the RUN ends");
    let body = lines[run..=end].join("\n");
    let clean = body.find("dnf clean all").expect("the cleanup");
    let rm_rf = body.find("/var/log/rhsm").expect("the cleanup's last path");
    let call = body
        .find("bash /tmp/verify-base.sh && rm /tmp/verify-base.sh")
        .expect("the call in the install RUN");
    let first_directory_command = ["install -d", "chown ", "chmod "]
        .iter()
        .filter_map(|c| body.find(c))
        .min()
        .unwrap_or_else(|| panic!("no directory command in the install RUN:\n{body}"));
    assert!(clean < rm_rf && rm_rf < call, "{body}");
    assert!(call < first_directory_command, "{body}");
    assert!(
        body.contains("install -d -o root -g root -m 00700 /etc/myapp"),
        "{body}"
    );
    assert_eq!(
        containerfile.matches("verify-base.sh").count(),
        // The FROM comment names it once, the COPY twice, the call twice.
        1 + 2 + 2,
        "{containerfile}"
    );
}

/// With no install line the call is a `RUN` of its own, still copied in
/// just before.
#[test]
fn verify_base_runs_alone_without_an_install_line() {
    let mut snap = host(&["/etc/myapp/app.conf"], &[]);
    snap.rpm = None;
    let out = export(&snap);
    let containerfile = containerfile(out.path());
    let lines: Vec<&str> = containerfile.lines().collect();
    let run = lines
        .iter()
        .position(|l| *l == "RUN bash /tmp/verify-base.sh && rm /tmp/verify-base.sh")
        .unwrap_or_else(|| panic!("a RUN of its own:\n{containerfile}"));
    assert_eq!(lines[run - 1], COPY_VERIFY_BASE, "{containerfile}");
    let config_copy = lines
        .iter()
        .position(|l| *l == "COPY config/etc/ /etc/")
        .expect("the configuration COPY");
    assert!(run < config_copy, "{containerfile}");
    assert!(out.path().join(VERIFY_BASE).exists());
}

/// A snapshot with no baseline stages no script and copies none.
#[test]
fn no_verify_base_without_baseline() {
    let mut snap = host(&["/etc/myapp/app.conf"], &[]);
    snap.baseline = None;
    assert!(VerifyBase::from_snapshot(&snap, &VerifiedUploads::new()).is_none());
    let out = export(&snap);
    assert!(!out.path().join(VERIFY_BASE).exists());
    let containerfile = containerfile(out.path());
    assert!(!containerfile.contains("verify-base.sh"), "{containerfile}");
}

/// The script's header and release block carry the base's facts, each
/// value one shell word.
#[test]
fn script_header_names_the_checked_base() {
    let snap = host(&["/etc/myapp/app.conf"], &[]);
    let verify = VerifyBase::from_snapshot(&snap, &VerifiedUploads::new()).expect("a baseline");
    assert_eq!(verify.release_name, "Red Hat Enterprise Linux 10.2");
    assert_eq!(verify.checked_distribution, "rhel");
    assert_eq!(verify.checked_release, "10.2");
    let script = verify.script();
    for line in [
        "#!/bin/bash",
        "# checked against this base:",
        "#   release  Red Hat Enterprise Linux 10.2",
        "#   digest   sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870",
        "set -euo pipefail",
        "checked_distribution=rhel",
        "checked_release=10.2",
        "# Package names, accounts and paths in the Containerfile come from a RHEL",
        "# 10.2 base. Another release can differ in any of them.",
        "source /etc/os-release",
        "echo \"verify-base.sh: this base has what the Containerfile relies on.\"",
    ] {
        assert!(script.lines().any(|l| l == line), "{line:?} in:\n{script}");
    }
}

/// The script names neither the scanned host nor the fleet: the build
/// copies it into an image layer, and removing it in a later layer does
/// not take its bytes out of the image. The reports keep that provenance.
#[test]
fn script_names_no_host_or_fleet() {
    let mut snap = host(&["/etc/myapp/app.conf"], &[]);
    snap.aggregate_meta = Some(AggregateSnapshotMeta {
        label: "web-fleet".into(),
        host_count: 1,
        hostnames: vec!["gateb-a".into()],
        merged_at: "2026-12-16T00:00:00Z".into(),
        baseline_provisional: false,
        section_host_counts: BTreeMap::new(),
        hosts: Vec::new(),
    });
    for (case, snap) in [
        ("host", host(&["/etc/myapp/app.conf"], &[])),
        ("fleet", snap),
    ] {
        let script = VerifyBase::from_snapshot(&snap, &VerifiedUploads::new())
            .expect("a baseline")
            .script();
        for identity in ["gateb-a", "web-fleet"] {
            assert!(
                !script.contains(identity),
                "{case}: {identity} in:\n{script}"
            );
        }
    }
}

/// A value from the snapshot that is not a bare shell word is quoted, so
/// it is data in the script.
#[test]
fn listed_values_are_shell_words() {
    let mut verify =
        VerifyBase::from_snapshot(&host(&[], &[]), &VerifiedUploads::new()).expect("a baseline");
    verify.checked_release = "10.2$(touch /x)".into();
    verify.written_directories.insert("/opt/my app".into());
    let script = verify.script();
    assert!(
        script.contains("checked_release='10.2$(touch /x)'"),
        "{script}"
    );
    assert!(script.contains("\n    '/opt/my app'\n"), "{script}");
}

/// The directories the base holds as links in the unmanaged cases, with
/// their targets: one holding two regular files, which a directory `COPY`
/// would carry, and one holding only a symlink, which a `mkdir -p` and
/// `ln -sfn` would make.
const COPIED_LINK: (&str, &str) = ("/opt/shared", "/usr/share/shared");
const LINK_ONLY_LINK: (&str, &str) = ("/opt/tools", "/usr/share/tools");

/// A host with unmanaged findings under [`COPIED_LINK`] and
/// [`LINK_ONLY_LINK`], which the base holds as links, and a file in
/// `/opt/app` as the control. Every regular file is recorded
/// `0640 root:adm`, a group the base holds, so the ownership block names
/// each file it plans in a `chown`.
fn unmanaged_under_link() -> InspectionSnapshot {
    use inspectah_core::types::nonrpm::{FileType, UnmanagedFile, UnmanagedFileSection};
    let mut snap = host(
        &[],
        &[
            ("/opt", directory()),
            (
                COPIED_LINK.0,
                BasePath::DirectoryLink {
                    target: COPIED_LINK.1.into(),
                },
            ),
            (
                LINK_ONLY_LINK.0,
                BasePath::DirectoryLink {
                    target: LINK_ONLY_LINK.1.into(),
                },
            ),
        ],
    );
    let adm = AccountName::parse("adm").expect("a name");
    snap.baseline
        .as_mut()
        .expect("a baseline")
        .accounts
        .groups
        .insert(adm.clone(), 4);
    let root = AccountRef::Named {
        name: AccountName::parse("root").expect("a name"),
        id: 0,
    };
    let adm = AccountRef::Named { name: adm, id: 4 };
    let mut ownership = OwnershipSection::default();
    let mut items = Vec::new();
    for path in [
        "/opt/shared/a.bin",
        "/opt/shared/b.bin",
        "/opt/app/tool.bin",
    ] {
        ownership.paths.insert(
            Destination::new(path).expect("a path"),
            PathRecord::File {
                host: Ownership::Recorded {
                    owner: root.clone(),
                    group: adm.clone(),
                    mode: Mode::new(0o640).expect("a mode"),
                },
                clamp: None,
            },
        );
        items.push(UnmanagedFile {
            path: path.into(),
            file_type: FileType::DataFile,
            disposition: Disposition::included(),
            ..Default::default()
        });
    }
    items.push(UnmanagedFile {
        path: "/opt/tools/tool".into(),
        file_type: FileType::Symlink,
        link_target: "/usr/bin/true".into(),
        disposition: Disposition::included(),
        ..Default::default()
    });
    snap.unmanaged_files = Some(UnmanagedFileSection {
        items,
        ..Default::default()
    });
    snap.ownership = Some(ownership);
    snap
}

/// `snap` exported as `inspectah scan` writes it: each unmanaged payload
/// bundled from a host root, then [`render_all`]. The export is under
/// `export/` in the returned directory; the snapshot is the bundled one.
fn scan_export(snap: &InspectionSnapshot) -> (TempDir, InspectionSnapshot) {
    use inspectah_collect::executor::mock::MockExecutor;
    use inspectah_core::machine_state::ScreenedExecutor;
    use inspectah_core::types::nonrpm::FileType;
    use inspectah_pipeline::render::unmanaged::bundle_unmanaged_files;

    let dir = TempDir::new().expect("tempdir");
    let host_root = dir.path().join("host");
    let mut exec = MockExecutor::new();
    for item in snap.unmanaged_files.iter().flat_map(|s| &s.items) {
        let on_disk = host_root.join(item.path.trim_start_matches('/'));
        std::fs::create_dir_all(on_disk.parent().expect("a parent")).expect("host dir");
        if item.file_type == FileType::Symlink {
            std::os::unix::fs::symlink(&item.link_target, &on_disk).expect("host link");
        } else {
            std::fs::write(&on_disk, b"payload\n").expect("host file");
            exec = exec.with_file_bytes(&item.path, b"payload\n");
        }
    }
    let out = dir.path().join("export");
    let mut snap = snap.clone();
    bundle_unmanaged_files(&mut snap, &out, &host_root, &ScreenedExecutor::new(&exec))
        .expect("bundle");
    render_all(&snap, &RenderContext { target: None }, &out).expect("render");
    (dir, snap)
}

/// Unmanaged findings under a directory the base holds as a link are
/// withheld like a configuration file there (§ 7.5): the directory of
/// regular files gets no `COPY`, the link-only directory no `mkdir` and
/// `ln`, one FIXME per link names it, its target and where the payloads
/// are, the payloads are kept under `base-links/` outside every copied
/// tree, and neither `verify-base.sh` nor the ownership block names a path
/// under either link. The control directory beside them is carried as
/// before.
#[test]
fn unmanaged_under_base_link_withheld() {
    let snap = unmanaged_under_link();
    let (dir, bundled) = scan_export(&snap);
    let out = dir.path().join("export");
    let containerfile = containerfile(&out);
    assert!(
        containerfile
            .lines()
            .any(|l| l == "COPY unmanaged/opt/app/tool.bin /opt/app/tool.bin"),
        "{containerfile}"
    );
    assert!(
        containerfile
            .lines()
            .any(|l| l.contains("chown") && l.contains("/opt/app/tool.bin")),
        "the control file is planned\n{containerfile}"
    );
    let dirs = listed(&bundled);

    for (link, target) in [COPIED_LINK, LINK_ONLY_LINK] {
        let under_link: Vec<&str> = containerfile
            .lines()
            .filter(|l| !l.starts_with('#') && l.contains(link))
            .collect();
        assert!(under_link.is_empty(), "{under_link:?}\n{containerfile}");
        let fixmes = fixmes_naming(&containerfile, link);
        assert_eq!(fixmes.len(), 1, "{link}\n{containerfile}");
        for part in [target, &format!("base-links{link}/")] {
            assert!(fixmes[0].contains(part), "{part:?} in {}", fixmes[0]);
        }
        assert!(
            !out.join("unmanaged").join(&link[1..]).exists(),
            "nothing under {link} is in the copied tree"
        );
        assert!(!dirs.iter().any(|d| d.starts_with(link)), "{dirs:?}");
    }
    for kept in ["a.bin", "b.bin"] {
        assert!(
            out.join("base-links/opt/shared").join(kept).is_file(),
            "{kept} is kept under base-links/"
        );
    }
    assert_eq!(
        std::fs::read_link(out.join("base-links/opt/tools/tool")).ok(),
        Some(std::path::PathBuf::from("/usr/bin/true")),
        "the symlink is kept under base-links/"
    );
}
