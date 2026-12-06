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
/// `COPY quadlet/` and nothing of it on the script's list.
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
    assert_eq!(verify.scanned_host, "gateb-a");
    let script = verify.script();
    for line in [
        "#!/bin/bash",
        "# gateb-a and checked it against this base:",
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
