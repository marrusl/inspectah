//! The account plan (containerfile simplification spec § 7.3, § 11.1
//! "Accounts table"): one row per `AccountPlan` kind, asserted on what the
//! export writes, the Containerfile, `sysusers/`, `verify-base.sh` and the
//! audit report, never on the plan alone.
//!
//! The fixture is the spec's: `appsvc`, a system account at uid 975 whose
//! primary group is `appgrp` at gid 970, and the local user `appuser` at
//! uid and gid 1001 in its group `appgroup`. Each case renders the export
//! the way `inspectah scan` does ([`render_all`]).

use std::collections::BTreeMap;
use std::path::Path;

use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::Disposition;
use inspectah_core::types::account_name::AccountName;
use inspectah_core::types::advisory::{IdHosts, SourceHosts};
use inspectah_core::types::aggregate::AggregateSnapshotMeta;
use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigSection};
use inspectah_core::types::destination::Destination;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::{
    AccountRef, AccountSource, AccountTally, GroupLookup, HostGroup, HostUser, Mode, Ownership,
    OwnershipSection, PathRecord, UserLookup,
};
use inspectah_core::types::rpm::{FileOwnershipEntry, PackageEntry, PackageState, RpmSection};
use inspectah_core::types::storage::{StorageSection, VarDirBacking, VarDirectory};
use inspectah_core::types::users::{LocalUserDelivery, UserGroupSection};
use inspectah_pipeline::render::render_all;
use serde_json::json;
use tempfile::TempDir;

const APPSVC_UID: u32 = 975;
const APPGRP_GID: u32 = 970;
const APPUSER_ID: u32 = 1001;
const DIRUSER_ID: u32 = 70002;

/// The file `appsvc` owns on the source host.
const APPSVC_FILE: &str = "/etc/appsvc/app.conf";
/// The package whose sysusers.d file declares `appsvc` on the host.
const APPSVC_PACKAGE: &str = "appsvc-server";
const APPSVC_SYSUSERS: &str = "/usr/lib/sysusers.d/appsvc.conf";

const COPY_SYSUSERS: &str = "COPY sysusers/ /usr/lib/sysusers.d/";
const ID_SECTION: &str = "# Accounts this image declares or uses by number";
const PROVISIONING_WHERE: &str =
    "\"the kickstart or blueprint, and the chown lines in the Containerfile\"";

fn name(n: &str) -> AccountName {
    AccountName::parse(n).unwrap_or_else(|e| panic!("{n}: {e}"))
}

fn named(n: &str, id: u32) -> AccountRef {
    AccountRef::Named { name: name(n), id }
}

fn recorded(owner: AccountRef, group: AccountRef, mode: u16) -> Ownership {
    Ownership::Recorded {
        owner,
        group,
        mode: Mode::new(mode).expect("a mode"),
    }
}

fn package_entry(pkg: &str, disposition: Disposition) -> PackageEntry {
    PackageEntry {
        name: pkg.into(),
        version: "1.0".into(),
        release: "1.el10".into(),
        arch: "x86_64".into(),
        state: PackageState::Added,
        disposition,
        source_repo: "appstream".into(),
        ..Default::default()
    }
}

/// The rpm RHEL 10.2 ships, which applies a package's sysusers.d files
/// at install.
const RHEL10_RPM: &str = "4.19.1.1";
/// The rpm RHEL 9.9 ships, which does not.
const RHEL9_RPM: &str = "4.16.1.3";

/// The base's `rpm` package at `version`.
fn base_rpm(version: &str) -> BaselinePackageEntry {
    BaselinePackageEntry {
        name: "rpm".into(),
        epoch: None,
        version: version.into(),
        release: "1.el10".into(),
        arch: "x86_64".into(),
    }
}

/// A RHEL 10.2 base with no accounts, and no packages but its rpm.
fn baseline() -> BaselineData {
    BaselineData {
        image_digest: "sha256:c31402d782de91c78d59f7fb838d7bfed8919aa50dd5e9491f6ce0fddba77870"
            .into(),
        packages: [("rpm.x86_64".to_string(), base_rpm(RHEL10_RPM))].into(),
        extracted_at: "2026-12-05T00:00:00Z".into(),
        release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            id: "rhel".into(),
            version_id: "10.2".into(),
            pretty_name: "Red Hat Enterprise Linux 10.2 (Coughlan)".into(),
            ..Default::default()
        },
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

/// Where a package a fixture names reaches.
#[derive(Clone, Copy)]
enum Reach {
    /// The base image ships it.
    Base,
    /// The export installs it.
    Installed,
    /// The host had it; the export leaves it out.
    NotInImage,
}

/// A hand-built snapshot: each builder call adds what the scan would
/// have recorded for it.
struct Fixture {
    snap: InspectionSnapshot,
}

impl Fixture {
    fn new() -> Self {
        let mut snap = InspectionSnapshot::new();
        snap.meta.insert("hostname".into(), "acct-host".into());
        snap.config = Some(ConfigSection::default());
        snap.ownership = Some(OwnershipSection::default());
        snap.users_groups = Some(UserGroupSection::default());
        snap.rpm = Some(RpmSection {
            packages_added: vec![package_entry("httpd", Disposition::included())],
            ..Default::default()
        });
        snap.baseline = Some(baseline());
        Self { snap }
    }

    fn section(&mut self) -> &mut OwnershipSection {
        self.snap.ownership.as_mut().expect("an ownership section")
    }

    fn base(&mut self) -> &mut BaselineData {
        self.snap.baseline.as_mut().expect("a baseline")
    }

    fn host_user(
        mut self,
        user: &str,
        uid: u32,
        group: &str,
        gid: u32,
        src: AccountSource,
    ) -> Self {
        self.section().users.insert(
            name(user),
            UserLookup::Found(HostUser {
                uid,
                primary_group: named(group, gid),
                home: format!("/var/lib/{user}"),
                source: src,
                declared_by: None,
            }),
        );
        self
    }

    fn host_group(mut self, group: &str, gid: u32, src: AccountSource) -> Self {
        self.section().groups.insert(
            name(group),
            GroupLookup::Found(HostGroup {
                gid,
                source: src,
                declared_by: None,
            }),
        );
        self
    }

    /// A system user in its own files, with its primary group.
    fn system_user(self, user: &str, uid: u32, group: &str, gid: u32) -> Self {
        self.host_user(user, uid, group, gid, AccountSource::LocalFiles)
            .host_group(group, gid, AccountSource::LocalFiles)
    }

    /// `appsvc` at 975 in `appgrp` at 970.
    fn appsvc(self) -> Self {
        self.system_user("appsvc", APPSVC_UID, "appgrp", APPGRP_GID)
    }

    /// A user and group a directory service serves.
    fn directory_user(self, user: &str, group: &str, id: u32) -> Self {
        self.host_user(user, id, group, id, AccountSource::Directory)
            .host_group(group, id, AccountSource::Directory)
    }

    /// The host's sysusers.d file `file` declares `account`.
    fn declared_by(mut self, user: bool, account: &str, file: &str) -> Self {
        let declaration = Some(file.to_owned());
        let section = self.section();
        if user {
            if let Some(UserLookup::Found(u)) = section.users.get_mut(&name(account)) {
                u.declared_by = declaration;
            }
        } else if let Some(GroupLookup::Found(g)) = section.groups.get_mut(&name(account)) {
            g.declared_by = declaration;
        }
        self
    }

    /// Package `pkg` ships `files` on the host and reaches the image as
    /// `reach` says.
    fn package(mut self, pkg: &str, files: &[&str], reach: Reach) -> Self {
        let rpm = self.snap.rpm.as_mut().expect("an rpm section");
        rpm.file_ownership.push(FileOwnershipEntry {
            package_name: pkg.into(),
            paths: files.iter().map(|f| f.to_string()).collect(),
        });
        match reach {
            Reach::Installed => rpm
                .packages_added
                .push(package_entry(pkg, Disposition::included())),
            Reach::NotInImage => rpm
                .packages_added
                .push(package_entry(pkg, Disposition::excluded())),
            Reach::Base => {
                self.base().packages.insert(
                    format!("{pkg}.x86_64"),
                    BaselinePackageEntry {
                        name: pkg.into(),
                        epoch: None,
                        version: "1.0".into(),
                        release: "1.el10".into(),
                        arch: "x86_64".into(),
                    },
                );
            }
        }
        self
    }

    /// `appsvc` declared by `appsvc.conf`, which `appsvc-server` ships.
    fn appsvc_from_package(self, reach: Reach) -> Self {
        self.declared_by(true, "appsvc", "appsvc.conf").package(
            APPSVC_PACKAGE,
            &[APPSVC_SYSUSERS],
            reach,
        )
    }

    /// A carried configuration file at `path`, recorded with `host`.
    fn config_owned(mut self, path: &str, content: &str, host: Ownership) -> Self {
        self.snap
            .config
            .as_mut()
            .expect("a config section")
            .files
            .push(ConfigFileEntry {
                path: path.into(),
                category: ConfigCategory::Other,
                content: content.into(),
                disposition: Disposition::included(),
                ..Default::default()
            });
        self.section().paths.insert(
            Destination::new(path).expect("a path"),
            PathRecord::File { host, clamp: None },
        );
        self
    }

    /// A carried file `owner` and `group` own, at `0640`.
    fn file(self, path: &str, owner: AccountRef, group: AccountRef) -> Self {
        self.config_owned(path, "key = value\n", recorded(owner, group, 0o640))
    }

    /// A recorded directory `owner` and `group` own, at `0750`: a carried
    /// file under it puts it in the plan.
    fn dir(mut self, path: &str, owner: AccountRef, group: AccountRef) -> Self {
        self.section().paths.insert(
            Destination::new(path).expect("a path"),
            PathRecord::Directory {
                host: recorded(owner, group, 0o750),
                clamp: None,
            },
        );
        self
    }

    /// The file `appsvc` and `appgrp` own.
    fn appsvc_file(self) -> Self {
        self.file(
            APPSVC_FILE,
            named("appsvc", APPSVC_UID),
            named("appgrp", APPGRP_GID),
        )
    }

    /// A carried tmpfiles.d fragment holding `lines`.
    fn tmpfiles(self, path: &str, lines: &str) -> Self {
        self.config_owned(
            path,
            lines,
            recorded(named("root", 0), named("root", 0), 0o644),
        )
    }

    fn base_user(mut self, user: &str, uid: u32) -> Self {
        self.base().accounts.users.insert(name(user), uid);
        self
    }

    fn base_group(mut self, group: &str, gid: u32) -> Self {
        self.base().accounts.groups.insert(name(group), gid);
        self
    }

    /// A local user in the users section and the host's files, its
    /// primary group `group`, a custom group unless it is the user's own.
    fn local_user(mut self, user: &str, uid: u32, group: &str, gid: u32) -> Self {
        let users = self.snap.users_groups.as_mut().expect("a users section");
        users.users.push(json!({
            "name": user, "uid": uid, "gid": gid,
            "home": format!("/home/{user}"), "shell": "/bin/bash",
            "primary_group": group, "group_gids": {group: gid},
            "supplementary_groups": []
        }));
        if group != user {
            users
                .groups
                .push(json!({"name": group, "gid": gid, "source": "custom"}));
        }
        self.host_user(user, uid, group, gid, AccountSource::LocalFiles)
            .host_group(group, gid, AccountSource::LocalFiles)
    }

    fn appuser(self) -> Self {
        self.local_user("appuser", APPUSER_ID, "appgroup", APPUSER_ID)
    }

    fn image_delivery(mut self) -> Self {
        self.snap
            .users_groups
            .as_mut()
            .expect("a users section")
            .local_user_delivery = LocalUserDelivery::Image;
        self
    }

    fn var_dir(
        mut self,
        path: &str,
        owner: AccountRef,
        group: AccountRef,
        backing: Option<VarDirBacking>,
    ) -> Self {
        let storage = self
            .snap
            .storage
            .get_or_insert_with(StorageSection::default);
        storage.var_directories.push(VarDirectory {
            path: path.into(),
            backing,
            ownership: recorded(owner, group, 0o750),
        });
        self
    }

    /// The base's rpm is at `version`.
    fn rpm_version(mut self, version: &str) -> Self {
        self.base()
            .packages
            .insert("rpm.x86_64".into(), base_rpm(version));
        self
    }

    /// The base facts hold no version for rpm.
    fn no_base_rpm(mut self) -> Self {
        self.base().packages.remove("rpm.x86_64");
        self
    }

    fn no_baseline(mut self) -> Self {
        self.snap.baseline = None;
        self
    }

    fn fleet(mut self) -> Self {
        self.snap.aggregate_meta = Some(AggregateSnapshotMeta {
            label: "fleet".into(),
            host_count: 2,
            hostnames: vec!["a".into(), "b".into()],
            merged_at: "2026-12-05T00:00:00Z".into(),
            baseline_provisional: false,
            section_host_counts: Default::default(),
            hosts: Vec::new(),
        });
        self
    }

    /// The fleet left `account` with no id to pin: `id` was pinned to
    /// another name.
    fn unpinned(mut self, user: bool, account: &str, id: u32) -> Self {
        let tally = AccountTally {
            ids: vec![IdHosts {
                id,
                hosts: vec!["a".into()],
            }],
            pinned: None,
            sources: vec![SourceHosts {
                source: AccountSource::LocalFiles,
                hosts: vec!["a".into()],
            }],
        };
        let fleet = &mut self.section().fleet;
        if user {
            fleet.users.insert(name(account), tally);
        } else {
            fleet.groups.insert(name(account), tally);
        }
        self
    }

    fn export(&self) -> Export {
        let dir = TempDir::new().expect("tempdir");
        render_all(&self.snap, &RenderContext { target: None }, dir.path()).expect("render");
        Export::read(dir)
    }
}

/// What one export wrote.
struct Export {
    containerfile: String,
    /// `sysusers/<file>` by file name.
    sysusers: BTreeMap<String, String>,
    verify: Option<String>,
    audit: String,
    /// `inspectah-users.ks`, empty when not written.
    kickstart: String,
    /// `inspectah-users.toml`, empty when not written.
    blueprint: String,
    _dir: TempDir,
}

impl Export {
    fn read(dir: TempDir) -> Self {
        let read = |p: &Path| std::fs::read_to_string(p).ok();
        let mut sysusers = BTreeMap::new();
        if let Ok(entries) = std::fs::read_dir(dir.path().join("sysusers")) {
            for entry in entries {
                let entry = entry.expect("an entry");
                sysusers.insert(
                    entry.file_name().to_string_lossy().into_owned(),
                    read(&entry.path()).expect("a sysusers file"),
                );
            }
        }
        Self {
            containerfile: read(&dir.path().join("Containerfile")).expect("a Containerfile"),
            sysusers,
            verify: read(&dir.path().join("verify-base.sh")),
            audit: read(&dir.path().join("audit-report.md")).unwrap_or_default(),
            kickstart: read(&dir.path().join("inspectah-users.ks")).unwrap_or_default(),
            blueprint: read(&dir.path().join("inspectah-users.toml")).unwrap_or_default(),
            _dir: dir,
        }
    }

    fn at(&self, needle: &str) -> usize {
        self.containerfile
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} is not rendered:\n{}", self.containerfile))
    }

    fn has_line(&self, line: &str) -> bool {
        self.containerfile.lines().any(|l| l == line)
    }

    fn verify(&self) -> &str {
        self.verify.as_deref().expect("verify-base.sh is staged")
    }

    /// The `chown -h` words that name `path`.
    fn chown_of(&self, path: &str) -> Option<String> {
        self.chowns_of(path).into_iter().next()
    }

    /// The `owner:group` of every `chown` or `chown -h` that names
    /// `path`: the directory commands' and the ownership block's.
    fn chowns_of(&self, path: &str) -> Vec<String> {
        self.containerfile
            .lines()
            .filter_map(|line| {
                let rest = line.split("chown ").nth(1)?;
                let rest = rest.strip_prefix("-h ").unwrap_or(rest);
                let mut words = rest.trim_end_matches(" \\").split(' ');
                let pair = words.next()?;
                words.any(|w| w == path).then(|| pair.to_string())
            })
            .collect()
    }

    /// No declaration anywhere: no `sysusers/`, no `COPY` of it, no
    /// `systemd-sysusers`, no sysusers loop in the script.
    fn assert_declares_nothing(&self, case: &str) {
        assert!(self.sysusers.is_empty(), "{case}: {:?}", self.sysusers);
        assert!(
            !self.containerfile.contains("sysusers/")
                && !self.containerfile.contains("systemd-sysusers"),
            "{case}:\n{}",
            self.containerfile
        );
        if let Some(verify) = &self.verify {
            assert!(!verify.contains("sysusers_file"), "{case}:\n{verify}");
        }
    }

    /// The `#` comment block that mentions `needle`, folded into one line.
    fn comment_with(&self, needle: &str) -> String {
        let lines: Vec<&str> = self.containerfile.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.starts_with('#') && l.contains(needle))
            .unwrap_or_else(|| panic!("no comment names {needle:?}:\n{}", self.containerfile));
        lines[at..]
            .iter()
            .take_while(|l| l.starts_with("# "))
            .map(|l| &l[2..])
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The § 7.3 file text for `appsvc`.
const APPSVC_FILE_TEXT: &str = "# appsvc owns files this image carries, and nothing creates it.\n\
# The id is the source host's. Change it here if your data uses another.\n\
u appsvc 975:appgrp \"appsvc\" /var/lib/appsvc\n";

/// The § 7.3 file text for `appgrp`.
const APPGRP_FILE_TEXT: &str = "# appgrp owns files this image carries, and nothing creates it.\n\
# The id is the source host's. Change it here if your data uses another.\n\
g appgrp 970\n";

// ── The Accounts table ──────────────────────────────────────────────

type Row = (&'static str, fn() -> Fixture, fn(&Export));

/// One row per `AccountPlan` kind (spec § 11.1, Accounts table).
#[test]
fn account_plan_rows() {
    let rows: &[Row] = &[
        ("InBase", in_base_fixture, in_base_check),
        (
            "PackageCreates",
            package_creates_fixture,
            package_creates_check,
        ),
        (
            "PackageCreates (base)",
            package_in_base_fixture,
            package_creates_check,
        ),
        (
            "ImageDelivered",
            image_delivered_fixture,
            image_delivered_check,
        ),
        (
            "CreatorNotInImage",
            creator_not_in_image_fixture,
            creator_not_in_image_check,
        ),
        ("Declare", declare_fixture, declare_check),
    ];
    let failed: Vec<String> = rows
        .iter()
        .filter_map(|(kind, fixture, check)| {
            let export = fixture().export();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(&export)))
                .err()
                .map(|panic| {
                    let why = panic
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    format!("{kind}: {why}")
                })
        })
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// `sssd` is in the base image's accounts.
fn in_base_fixture() -> Fixture {
    Fixture::new()
        .system_user("sssd", 993, "sssd", 993)
        .base_user("sssd", 993)
        .base_group("sssd", 993)
        .file("/etc/sssd/app.conf", named("sssd", 993), named("sssd", 993))
}

fn in_base_check(e: &Export) {
    e.assert_declares_nothing("InBase");
    assert_eq!(
        e.chown_of("/etc/sssd/app.conf").as_deref(),
        Some("sssd:sssd")
    );
    assert!(!e.verify().contains(ID_SECTION), "{}", e.verify());
    assert!(!e.audit.contains("`sssd`"), "{}", e.audit);
}

/// `appsvc` comes from `appsvc-server`, which the export installs.
fn package_creates_fixture() -> Fixture {
    Fixture::new()
        .appsvc()
        .appsvc_from_package(Reach::Installed)
        .declared_by(false, "appgrp", "appsvc.conf")
        .appsvc_file()
}

/// `appsvc` comes from `appsvc-server`, which the base image ships.
fn package_in_base_fixture() -> Fixture {
    Fixture::new()
        .appsvc()
        .appsvc_from_package(Reach::Base)
        .declared_by(false, "appgrp", "appsvc.conf")
        .appsvc_file()
}

fn package_creates_check(e: &Export) {
    e.assert_declares_nothing("PackageCreates");
    assert_eq!(e.chown_of(APPSVC_FILE).as_deref(), Some("appsvc:appgrp"));
    assert!(!e.verify().contains(ID_SECTION), "{}", e.verify());
}

/// `appuser`, a local user, delivered by the image.
fn image_delivered_fixture() -> Fixture {
    Fixture::new().appuser().image_delivery().file(
        "/etc/appuser.conf",
        named("appuser", APPUSER_ID),
        named("appgroup", APPUSER_ID),
    )
}

fn image_delivered_check(e: &Export) {
    e.assert_declares_nothing("ImageDelivered");
    assert_eq!(
        e.chown_of("/etc/appuser.conf").as_deref(),
        Some("appuser:appgroup")
    );
    assert!(!e.verify().contains(ID_SECTION), "{}", e.verify());
}

/// `appsvc` is declared by `appsvc.conf`, shipped by `appsvc-server`,
/// which is neither in the base nor in the install set.
fn creator_not_in_image_fixture() -> Fixture {
    Fixture::new()
        .appsvc()
        .appsvc_from_package(Reach::NotInImage)
        .declared_by(false, "appgrp", "appsvc.conf")
        .appsvc_file()
}

fn creator_not_in_image_check(e: &Export) {
    e.assert_declares_nothing("CreatorNotInImage");
    assert_eq!(e.chown_of(APPSVC_FILE), None, "{}", e.containerfile);
    let comment = [
        "# /etc/appsvc/app.conf: owned by appsvc on the source host; appsvc comes from",
        "# appsvc-server, which this image does not install.",
    ];
    let lines: Vec<&str> = e.containerfile.lines().collect();
    assert!(
        lines.windows(2).any(|w| w == comment),
        "{}",
        e.containerfile
    );
    assert!(
        e.audit
            .lines()
            .any(|l| l.contains("`appsvc`") && l.contains("`appsvc-server`")),
        "{}",
        e.audit
    );
}

/// Nothing creates `appsvc` or `appgrp`.
fn declare_fixture() -> Fixture {
    Fixture::new().appsvc().appsvc_file()
}

fn declare_check(e: &Export) {
    assert!(e.has_line(COPY_SYSUSERS), "{}", e.containerfile);
    let call = "RUN systemd-sysusers /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf";
    assert!(e.has_line(call), "{}", e.containerfile);
    assert!(e.at(COPY_SYSUSERS) < e.at(call));
    assert!(e.at(call) < e.at("RUN dnf install"), "{}", e.containerfile);
    assert!(
        e.has_line("# appsvc and appgrp own files this image carries, and nothing creates them."),
        "{}",
        e.containerfile
    );
    assert_eq!(
        e.sysusers.keys().map(String::as_str).collect::<Vec<_>>(),
        ["00-appgrp.conf", "00-appsvc.conf"]
    );
    assert_eq!(e.sysusers["00-appsvc.conf"], APPSVC_FILE_TEXT);
    assert_eq!(e.sysusers["00-appgrp.conf"], APPGRP_FILE_TEXT);
    assert_eq!(e.chown_of(APPSVC_FILE).as_deref(), Some("appsvc:appgrp"));
    assert!(
        e.verify().contains(
            "for sysusers_file in /usr/lib/sysusers.d/00-appgrp.conf /usr/lib/sysusers.d/00-appsvc.conf; do"
        ),
        "{}",
        e.verify()
    );
    assert!(e.verify().contains(ID_SECTION));
    assert!(!e.containerfile.contains("useradd"), "{}", e.containerfile);
    assert!(!e.containerfile.contains("groupadd"), "{}", e.containerfile);
    assert!(e.audit.contains("`sysusers/00-appsvc.conf`"), "{}", e.audit);
}

// ── Named cases ─────────────────────────────────────────────────────

/// A package that only owns files under `appsvc` is not evidence that it
/// creates the account: no sysusers.d file of its declares it.
#[test]
fn package_owning_files_is_not_creator() {
    let e = Fixture::new()
        .appsvc()
        .package(APPSVC_PACKAGE, &[APPSVC_FILE], Reach::Installed)
        .appsvc_file()
        .export();
    assert_eq!(
        e.sysusers.get("00-appsvc.conf").map(String::as_str),
        Some(APPSVC_FILE_TEXT)
    );
}

/// The base gives uid 975 to `other`: the file names it in a FIXME.
#[test]
fn declare_base_holder_fixme() {
    let e = Fixture::new()
        .appsvc()
        .appsvc_file()
        .base_user("other", APPSVC_UID)
        .export();
    let file = &e.sysusers["00-appsvc.conf"];
    let fixme = file
        .lines()
        .find(|l| l.starts_with("# FIXME:"))
        .unwrap_or_else(|| panic!("no FIXME:\n{file}"));
    assert!(fixme.contains("other") && fixme.contains("975"), "{fixme}");
    assert!(
        file.ends_with("u appsvc 975:appgrp \"appsvc\" /var/lib/appsvc\n"),
        "{file}"
    );
    assert!(
        !e.sysusers["00-appgrp.conf"].contains("FIXME"),
        "{}",
        e.sysusers["00-appgrp.conf"]
    );
}

/// A same-named pair on one host is one file, the `g` line first.
#[test]
fn same_named_pair_single_host() {
    let e = Fixture::new()
        .system_user("appsvc", APPSVC_UID, "appsvc", 976)
        .file(
            APPSVC_FILE,
            named("appsvc", APPSVC_UID),
            named("appsvc", 976),
        )
        .export();
    assert_eq!(
        e.sysusers.keys().map(String::as_str).collect::<Vec<_>>(),
        ["00-appsvc.conf"]
    );
    let lines: Vec<&str> = e.sysusers["00-appsvc.conf"]
        .lines()
        .filter(|l| !l.starts_with('#'))
        .collect();
    assert_eq!(
        lines,
        [
            "g appsvc 976",
            "u appsvc 975:appsvc \"appsvc\" /var/lib/appsvc"
        ]
    );
    assert!(e.has_line("RUN systemd-sysusers /usr/lib/sysusers.d/00-appsvc.conf"));
}

/// A fleet left `appsvc` unpinned: its line says `-` and the script checks
/// nothing for it.
#[test]
fn declare_unpinned_fleet() {
    let e = Fixture::new()
        .fleet()
        .appsvc()
        .unpinned(true, "appsvc", 960)
        .unpinned(false, "appgrp", 961)
        .appsvc_file()
        .export();
    let user = e.sysusers.get("00-appsvc.conf").expect("a file");
    assert!(
        user.contains("u appsvc -:appgrp \"appsvc\" /var/lib/appsvc"),
        "{user}"
    );
    let group = e.sysusers.get("00-appgrp.conf").expect("a file");
    assert!(group.lines().any(|l| l == "g appgrp -"), "{group}");
    assert!(!e.verify().contains(ID_SECTION), "{}", e.verify());
}

/// A declared user gets `systemd-sysusers`' default shell; a local user
/// the image creates keeps the host's.
#[test]
fn declared_user_has_no_shell() {
    let e = Fixture::new()
        .appsvc()
        .appsvc_file()
        .appuser()
        .image_delivery()
        .file(
            "/etc/appuser.conf",
            named("appuser", APPUSER_ID),
            named("appgroup", APPUSER_ID),
        )
        .export();
    for (file, text) in &e.sysusers {
        for line in text.lines().filter(|l| l.starts_with("u ")) {
            assert!(
                !line.contains("/bin/bash") && !line.contains("nologin"),
                "{file}: {line}"
            );
            assert_eq!(line.split_whitespace().count(), 5, "{file}: {line}");
        }
    }
    let useradd = e
        .containerfile
        .lines()
        .find(|l| l.contains("useradd") && l.contains("appuser"))
        .unwrap_or_else(|| panic!("no useradd for appuser:\n{}", e.containerfile));
    assert!(useradd.contains("-s '/bin/bash'"), "{useradd}");
}

/// `appsvc`'s primary group `appgrp` comes from `appgrp-server`, in the
/// install set: nothing is declared, the file stays `root:root` with the
/// § 7.3 comment, and the notice says why.
#[test]
fn primary_group_from_package_falls_back() {
    let e = Fixture::new()
        .appsvc()
        .declared_by(false, "appgrp", "appgrp.conf")
        .package(
            "appgrp-server",
            &["/usr/lib/sysusers.d/appgrp.conf"],
            Reach::Installed,
        )
        .file(APPSVC_FILE, named("appsvc", APPSVC_UID), named("root", 0))
        .export();
    e.assert_declares_nothing("PrimaryGroupFromPackage");
    assert_eq!(e.chown_of(APPSVC_FILE), None, "{}", e.containerfile);
    assert_eq!(
        e.comment_with("/etc/appsvc/app.conf: owned by appsvc"),
        "/etc/appsvc/app.conf: owned by appsvc on the source host. Its primary group appgrp \
         comes from appgrp-server, so appsvc is not declared here; declare it in a \
         sysusers.d file after that package if the image needs it."
    );
    assert!(
        e.audit
            .lines()
            .any(|l| l.contains("user `appsvc`") && l.contains("`appgrp-server`")),
        "{}",
        e.audit
    );
}

/// `appsvc`'s primary group `appgrp` comes from `appgrp-server`, which the
/// image does not install: nothing is declared, the file stays
/// `root:root`, and the comment and the notice say the image lacks the
/// package rather than recommend declaring after it.
#[test]
fn primary_group_creator_not_in_image_falls_back() {
    let e = Fixture::new()
        .appsvc()
        .declared_by(false, "appgrp", "appgrp.conf")
        .package(
            "appgrp-server",
            &["/usr/lib/sysusers.d/appgrp.conf"],
            Reach::NotInImage,
        )
        .file(APPSVC_FILE, named("appsvc", APPSVC_UID), named("root", 0))
        .export();
    e.assert_declares_nothing("PrimaryGroupNotInImage");
    assert_eq!(e.chown_of(APPSVC_FILE), None, "{}", e.containerfile);
    assert_eq!(
        e.comment_with("/etc/appsvc/app.conf: owned by appsvc"),
        "/etc/appsvc/app.conf: owned by appsvc on the source host; its primary group \
         appgrp comes from appgrp-server, which this image does not install."
    );
    let row = e
        .audit
        .lines()
        .find(|l| l.contains("user `appsvc`") && l.contains("`appgrp-server`"))
        .unwrap_or_else(|| panic!("no row for appsvc:\n{}", e.audit));
    assert!(row.contains("which this image does not install"), "{row}");
    assert!(!row.contains("after that package"), "{row}");
    assert!(!e.containerfile.contains("after that package"));
}

// ── Decision order ──────────────────────────────────────────────────

/// A local user and its group the base already holds plan `InBase`
/// before the local arm: chowned by name everywhere, the directory
/// commands included, with no numeric check and no fallback, under either
/// delivery.
#[test]
fn local_account_in_base_plans_in_base() {
    for image in [false, true] {
        let mut f = Fixture::new()
            .appuser()
            .base_user("appuser", APPUSER_ID)
            .base_group("appgroup", APPUSER_ID)
            .dir(
                "/etc/appuser",
                named("appuser", APPUSER_ID),
                named("appgroup", APPUSER_ID),
            )
            .file(
                "/etc/appuser/app.conf",
                named("appuser", APPUSER_ID),
                named("appgroup", APPUSER_ID),
            );
        if image {
            f = f.image_delivery();
        }
        let e = f.export();
        let case = if image { "image" } else { "provisioning" };
        e.assert_declares_nothing(case);
        for path in ["/etc/appuser", "/etc/appuser/app.conf"] {
            let chowns = e.chowns_of(path);
            assert!(
                !chowns.is_empty() && chowns.iter().all(|c| c == "appuser:appgroup"),
                "{case} {path}: {chowns:?}\n{}",
                e.containerfile
            );
        }
        assert!(
            !e.verify().contains("check_account "),
            "{case}: {}",
            e.verify()
        );
        assert!(!e.audit.contains("not delivered"), "{case}: {}", e.audit);
    }
}

/// A local user and group the base already holds are `InBase`, so the
/// users section creates neither: no `useradd` or `groupadd` line, and no
/// kickstart or blueprint entry, under either delivery. A local user the
/// base lacks still gets all of them.
#[test]
fn local_account_in_base_is_not_created() {
    for image in [false, true] {
        let mut f = Fixture::new()
            .appuser()
            .base_user("appuser", APPUSER_ID)
            .base_group("appgroup", APPUSER_ID)
            .local_user("newuser", 1002, "newuser", 1002);
        if image {
            f = f.image_delivery();
        }
        let e = f.export();
        let case = if image { "image" } else { "provisioning" };
        let creates = |line: &str, account: &str| {
            (line.contains("useradd") || line.contains("groupadd"))
                && line.split_whitespace().any(|word| word == account)
        };
        for account in ["appuser", "appgroup"] {
            assert!(
                !e.containerfile.lines().any(|l| creates(l, account)),
                "{case}: {account} is created\n{}",
                e.containerfile
            );
        }
        assert!(
            !e.kickstart.contains("--name=appuser") && !e.kickstart.contains("--name=appgroup"),
            "{case}: {}",
            e.kickstart
        );
        assert!(
            !e.blueprint.contains("\"appuser\"") && !e.blueprint.contains("\"appgroup\""),
            "{case}: {}",
            e.blueprint
        );
        assert_eq!(
            e.containerfile.lines().any(|l| creates(l, "newuser")),
            image,
            "{case}: newuser\n{}",
            e.containerfile
        );
        assert!(
            e.kickstart.contains("user --name=newuser"),
            "{case}: {}",
            e.kickstart
        );
        assert!(
            e.blueprint.contains("name = \"newuser\""),
            "{case}: {}",
            e.blueprint
        );
        // The Containerfile promises only the users the base lacks and no
        // package in the image creates. (This
        // fixture's users carry no audit-table fields, so the audit's own
        // sentence is covered in `render::audit`'s delivery test.)
        assert_eq!(
            e.containerfile.contains(
                "# Local user delivery is set to Image: each local user the base image lacks\n\
                 # is created here too, unless a package in the image creates it."
            ),
            image,
            "{case}: {}",
            e.containerfile
        );
        assert!(
            !e.containerfile
                .contains("every local user is created here too"),
            "{case}"
        );
    }
}

/// A directory-service account the base holds plans `InBase`: chowned by
/// name, never by number, and nothing checks its id.
#[test]
fn directory_account_in_base_plans_in_base() {
    let e = Fixture::new()
        .directory_user("diruser", "dirusers", DIRUSER_ID)
        .base_user("diruser", DIRUSER_ID)
        .base_group("dirusers", DIRUSER_ID)
        .file(
            "/etc/diruser.conf",
            named("diruser", DIRUSER_ID),
            named("dirusers", DIRUSER_ID),
        )
        .export();
    e.assert_declares_nothing("directory InBase");
    assert_eq!(
        e.chown_of("/etc/diruser.conf").as_deref(),
        Some("diruser:dirusers"),
        "{}",
        e.containerfile
    );
    assert!(!e.verify().contains("check_account "), "{}", e.verify());
}

/// A local user and group whose names a package in the install set
/// declares in its sysusers.d file plan `PackageCreates`: chowned by
/// name, no numeric check. Under every delivery, and in a fleet as on a
/// single host: when the Containerfile creates local users, it creates no
/// account the package creates, since dnf creates it first and a later
/// `useradd` or `groupadd` of that name fails the build.
#[test]
fn local_account_created_by_package_plans_package_creates() {
    let cases: [(&str, Step); 3] = [
        ("provisioning", |f| f),
        ("image", Fixture::image_delivery),
        ("fleet image", |f| f.image_delivery().fleet()),
    ];
    for (case, delivery) in cases {
        let e = delivery(
            Fixture::new()
                .appuser()
                .declared_by(true, "appuser", "appuser.conf")
                .declared_by(false, "appgroup", "appuser.conf")
                .package(
                    "appuser-server",
                    &["/usr/lib/sysusers.d/appuser.conf"],
                    Reach::Installed,
                )
                .file(
                    "/etc/appuser.conf",
                    named("appuser", APPUSER_ID),
                    named("appgroup", APPUSER_ID),
                ),
        )
        .export();
        e.assert_declares_nothing(case);
        assert_eq!(
            e.chown_of("/etc/appuser.conf").as_deref(),
            Some("appuser:appgroup"),
            "{case}: {}",
            e.containerfile
        );
        assert!(
            !e.verify().contains("check_account "),
            "{case}: {}",
            e.verify()
        );
        let creating: Vec<&str> = e
            .containerfile
            .lines()
            .filter(|l| {
                !l.trim_start().starts_with('#')
                    && ["useradd", "groupadd", "sysusers"]
                        .iter()
                        .any(|c| l.contains(c))
                    && ["appuser", "appgroup"].iter().any(|a| l.contains(a))
            })
            .collect();
        assert!(
            creating.is_empty(),
            "{case}: {creating:?}\n{}",
            e.containerfile
        );
        // The image has the user once dnf installs the package, so the
        // blueprint leaves out its gid: osbuild's `usermod` of an
        // existing user fails on a numeric gid.
        let user: Vec<&str> = e
            .blueprint
            .split("[[customizations.user]]")
            .nth(1)
            .unwrap_or_else(|| panic!("{case}: a user block\n{}", e.blueprint))
            .lines()
            .skip(1)
            .take_while(|l| !l.is_empty())
            .collect();
        assert!(
            user.contains(&"name = \"appuser\""),
            "{case}: {}",
            e.blueprint
        );
        assert!(
            !user.iter().any(|l| l.starts_with("gid = ")),
            "{case}: {}",
            e.blueprint
        );
        assert!(
            user.contains(&PACKAGE_GID_COMMENT),
            "{case}: {}",
            e.blueprint
        );
    }
}

/// The blueprint's note in place of the gid of `appuser`, which a package
/// in the image creates.
const PACKAGE_GID_COMMENT: &str = "# No gid: a package in the image creates appuser, \
     and bootc-image-builder cannot set a gid on a user that exists.";

/// A builder step a case adds to its fixture.
type Step = fn(Fixture) -> Fixture;

/// A system user's primary group is checked in the same order: a local
/// or directory group the base holds is `InBase`, so the user is
/// declared in it rather than falling back.
#[test]
fn primary_group_in_base_declares_user() {
    let cases: [(&str, Step); 2] = [
        ("local", |f| {
            f.local_user("appuser", APPUSER_ID, "appgroup", APPUSER_ID)
        }),
        ("directory", |f| {
            f.host_group("appgroup", APPUSER_ID, AccountSource::Directory)
        }),
    ];
    for (case, group) in cases {
        let e = group(Fixture::new())
            .host_user(
                "appsvc",
                APPSVC_UID,
                "appgroup",
                APPUSER_ID,
                AccountSource::LocalFiles,
            )
            .base_group("appgroup", APPUSER_ID)
            .file(APPSVC_FILE, named("appsvc", APPSVC_UID), named("root", 0))
            .export();
        assert_eq!(
            e.sysusers.keys().map(String::as_str).collect::<Vec<_>>(),
            ["00-appsvc.conf"],
            "{case}: {}",
            e.containerfile
        );
        assert!(
            e.sysusers["00-appsvc.conf"]
                .ends_with("u appsvc 975:appgroup \"appsvc\" /var/lib/appsvc\n"),
            "{case}: {}",
            e.sysusers["00-appsvc.conf"]
        );
        assert_eq!(
            e.chown_of(APPSVC_FILE).as_deref(),
            Some("appsvc:root"),
            "{case}: {}",
            e.containerfile
        );
    }
}

/// A provisioned user with a numeric `chown` is checked by id; one named
/// only in a tmpfiles.d line is not.
#[test]
fn provisioned_numeric_check() {
    let e = Fixture::new()
        .appuser()
        .file(
            "/etc/appuser.conf",
            named("appuser", APPUSER_ID),
            named("appgroup", APPUSER_ID),
        )
        .export();
    assert_eq!(
        e.chown_of("/etc/appuser.conf").as_deref(),
        Some("1001:1001")
    );
    let verify = e.verify();
    assert!(
        verify.contains(&format!(
            "check_account passwd appuser 1001 {PROVISIONING_WHERE}\n\
             check_account group appgroup 1001 {PROVISIONING_WHERE}\n"
        )),
        "{verify}"
    );
    assert!(
        verify.contains(
            "# appuser's files are copied with numeric ids, because provisioning creates\n\
             # appuser after the image is built.\n"
        ),
        "{verify}"
    );
    assert!(!e.containerfile.contains("getent"), "{}", e.containerfile);

    let e = Fixture::new()
        .appuser()
        .tmpfiles(
            "/etc/tmpfiles.d/app.conf",
            "d /run/app 0750 appuser appgroup -\n",
        )
        .export();
    assert!(!e.verify().contains("check_account "), "{}", e.verify());
}

/// A directory-service account named only in an active `migrated-var.conf`
/// line: the line writes the id, and the script checks each id; named
/// only in an advisory `#d` line, nothing is checked.
#[test]
fn var_only_directory_service_check() {
    let e = Fixture::new()
        .directory_user("diruser", "dirusers", DIRUSER_ID)
        .var_dir(
            "/var/lib/diruser",
            named("diruser", DIRUSER_ID),
            named("dirusers", DIRUSER_ID),
            None,
        )
        .export();
    let verify = e.verify();
    for check in [
        "check_account passwd diruser 70002 ",
        "check_account group dirusers 70002 ",
    ] {
        assert_eq!(
            verify.lines().filter(|l| l.starts_with(check)).count(),
            1,
            "{check}:\n{verify}"
        );
    }

    let e = Fixture::new()
        .directory_user("diruser", "dirusers", DIRUSER_ID)
        .var_dir(
            "/var/lib/diruser",
            named("diruser", DIRUSER_ID),
            named("dirusers", DIRUSER_ID),
            Some(VarDirBacking::RpmOwned {
                package: "vendor-dirs".into(),
            }),
        )
        .export();
    assert!(!e.verify().contains("check_account "), "{}", e.verify());
}

/// No `baseline`: `appsvc` is declared as if the base were empty, and no
/// `verify-base.sh` is staged.
#[test]
fn base_unknown_declares_as_if_base_empty() {
    let e = Fixture::new().appsvc().appsvc_file().no_baseline().export();
    assert_eq!(
        e.sysusers.get("00-appsvc.conf").map(String::as_str),
        Some(APPSVC_FILE_TEXT)
    );
    assert!(e.has_line(COPY_SYSUSERS), "{}", e.containerfile);
    assert!(e.verify.is_none());
}

// ── Fleet ────────────────────────────────────────────────────────────

/// The `RUN systemd-sysusers` lines, each as its file names.
fn sysusers_calls(e: &Export) -> Vec<(usize, Vec<String>)> {
    let mut calls = Vec::new();
    let mut offset = 0;
    for line in e.containerfile.split_inclusive('\n') {
        if let Some(rest) = line.trim_end().strip_prefix("RUN systemd-sysusers ") {
            let files = rest
                .split_whitespace()
                .filter_map(|f| f.strip_prefix("/usr/lib/sysusers.d/"))
                .map(str::to_string)
                .collect();
            calls.push((offset, files));
        }
        offset += line.len();
    }
    calls
}

/// A fleet with image delivery: every local group and user is created
/// once, before the repositories, each step's local lines after that
/// step's `systemd-sysusers` call; the Users section creates nothing.
#[test]
fn fleet_accounts_phase_order() {
    let e = Fixture::new()
        .fleet()
        .appsvc()
        .appsvc_file()
        .appuser()
        .image_delivery()
        .file(
            "/etc/appuser.conf",
            named("appuser", APPUSER_ID),
            named("appgroup", APPUSER_ID),
        )
        .export();
    let calls = sysusers_calls(&e);
    let files: Vec<&Vec<String>> = calls.iter().map(|(_, f)| f).collect();
    assert_eq!(
        files,
        [
            &vec!["00-appgrp.conf".to_string()],
            &vec!["00-appsvc.conf".to_string()]
        ],
        "{}",
        e.containerfile
    );
    let groupadd = e.at("groupadd -g 1001 appgroup");
    let useradd = e.at("RUN useradd");
    assert_eq!(
        e.containerfile.matches("groupadd -g 1001 appgroup").count(),
        1
    );
    assert_eq!(
        e.containerfile.matches("RUN useradd").count(),
        1,
        "{}",
        e.containerfile
    );
    let install = e.at("RUN dnf install");
    assert!(
        calls[0].0 < groupadd && groupadd < calls[1].0,
        "{}",
        e.containerfile
    );
    assert!(
        calls[1].0 < useradd && useradd < install,
        "{}",
        e.containerfile
    );
    let users = e.containerfile.find("# === Users and Groups ===");
    if let Some(users) = users {
        let section = &e.containerfile[users..];
        let section = &section[..section[3..].find("# ===").map_or(section.len(), |i| i + 3)];
        assert!(
            !section.contains("groupadd") && !section.contains("useradd"),
            "{section}"
        );
    }
}

/// A local group at a fixed gid is created before the call that names an
/// unpinned group, so `systemd-sysusers` cannot allocate that gid.
#[test]
fn fleet_local_fixed_gid_before_unpinned_group() {
    let e = Fixture::new()
        .fleet()
        .system_user("appsvc", APPSVC_UID, "appgrp", 981)
        .unpinned(false, "appgrp", 981)
        .appsvc_file()
        .local_user("appuser", APPUSER_ID, "appgroup", 981)
        .image_delivery()
        .file(
            "/etc/appuser.conf",
            named("appuser", APPUSER_ID),
            named("appgroup", 981),
        )
        .export();
    let groupadd = e.at("groupadd -g 981 appgroup");
    let (call, _) = sysusers_calls(&e)
        .into_iter()
        .find(|(_, files)| files.iter().any(|f| f == "00-appgrp.conf"))
        .unwrap_or_else(|| panic!("no call names 00-appgrp.conf:\n{}", e.containerfile));
    assert!(groupadd < call, "{}", e.containerfile);
}

/// An unpinned group whose file sorts first still runs after the pinned
/// one, and no call names both.
#[test]
fn fleet_unpinned_file_sorting_first_runs_in_later_call() {
    let e = Fixture::new()
        .fleet()
        .host_group("aagrp", 982, AccountSource::LocalFiles)
        .host_group("bbgrp", 982, AccountSource::LocalFiles)
        .unpinned(false, "aagrp", 982)
        .file("/etc/aa.conf", named("root", 0), named("aagrp", 982))
        .file("/etc/bb.conf", named("root", 0), named("bbgrp", 982))
        .export();
    assert!(
        e.sysusers["00-aagrp.conf"]
            .lines()
            .any(|l| l == "g aagrp -")
    );
    assert!(
        e.sysusers["00-bbgrp.conf"]
            .lines()
            .any(|l| l == "g bbgrp 982")
    );
    let calls = sysusers_calls(&e);
    let position = |file: &str| {
        calls
            .iter()
            .position(|(_, files)| files.iter().any(|f| f == file))
            .unwrap_or_else(|| panic!("no call names {file}:\n{}", e.containerfile))
    };
    assert!(position("00-bbgrp.conf") < position("00-aagrp.conf"));
    assert!(
        calls.iter().all(|(_, files)| files.len() == 1),
        "{}",
        e.containerfile
    );
}

/// In a fleet a same-named pair is two files, each in its own step's
/// call: the `g` line in `00-<name>.conf`, the `u` line in `01-<name>.conf`.
#[test]
fn fleet_same_named_pair_two_files() {
    let e = Fixture::new()
        .fleet()
        .system_user("appsvc", APPSVC_UID, "appsvc", 976)
        .file(
            APPSVC_FILE,
            named("appsvc", APPSVC_UID),
            named("appsvc", 976),
        )
        .export();
    let body = |file: &str| -> Vec<String> {
        e.sysusers[file]
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(str::to_string)
            .collect()
    };
    assert_eq!(body("00-appsvc.conf"), ["g appsvc 976"]);
    assert_eq!(
        body("01-appsvc.conf"),
        ["u appsvc 975:appsvc \"appsvc\" /var/lib/appsvc"]
    );
    let files: Vec<Vec<String>> = sysusers_calls(&e).into_iter().map(|(_, f)| f).collect();
    assert_eq!(
        files,
        [
            vec!["00-appsvc.conf".to_string()],
            vec!["01-appsvc.conf".to_string()]
        ]
    );
}

/// The fleet's System Accounts comment promises the source host's ids
/// only when every declaration is pinned, and names the `01-` file a
/// split same-named pair uses.
#[test]
fn fleet_declarations_comment() {
    let e = Fixture::new()
        .fleet()
        .appsvc()
        .unpinned(true, "appsvc", 960)
        .unpinned(false, "appgrp", 961)
        .appsvc_file()
        .export();
    let text = e.comment_with("nothing creates them");
    assert!(!text.contains("source host's ids"), "{text}");
    assert!(
        text.contains("where the id is -, systemd-sysusers picks one"),
        "{text}"
    );
    assert!(text.contains("in its own file"), "{text}");

    let e = Fixture::new()
        .fleet()
        .system_user("appsvc", APPSVC_UID, "appsvc", 976)
        .file(
            APPSVC_FILE,
            named("appsvc", APPSVC_UID),
            named("appsvc", 976),
        )
        .export();
    let text = e.comment_with("nothing creates it");
    assert!(!text.contains("in its own file"), "{text}");
    assert!(
        text.contains("00-<name>.conf") && text.contains("01-<name>.conf"),
        "{text}"
    );
    assert!(text.contains("The ids are the source host's"), "{text}");
}

// ── Package sysusers.d files on a base whose rpm does not apply them ─

/// The install `RUN`'s line that applies the creating packages'
/// sysusers.d files.
const PACKAGE_SYSUSERS_LINE: &str =
    "    && systemd-sysusers /usr/lib/sysusers.d/appsvc.conf /usr/lib/sysusers.d/batch.conf \\";

/// `appsvc` and `appgrp` from `appsvc-server`'s `appsvc.conf`, and
/// `batchsvc` from `batch-server`'s `batch.conf`, both installed; the
/// directory `/etc/appsvc` is made at `appsvc:appgrp`.
fn package_sysusers_fixture() -> Fixture {
    Fixture::new()
        .appsvc()
        .appsvc_from_package(Reach::Installed)
        .declared_by(false, "appgrp", "appsvc.conf")
        .dir(
            "/etc/appsvc",
            named("appsvc", APPSVC_UID),
            named("appgrp", APPGRP_GID),
        )
        .appsvc_file()
        .system_user("batchsvc", 976, "batchsvc", 976)
        .declared_by(true, "batchsvc", "batch.conf")
        .declared_by(false, "batchsvc", "batch.conf")
        .package(
            "batch-server",
            &["/usr/lib/sysusers.d/batch.conf"],
            Reach::Installed,
        )
        .file(
            "/etc/batch.conf",
            named("batchsvc", 976),
            named("batchsvc", 976),
        )
}

/// Where rpm does not apply sysusers.d at install (rpm before 4.19, as on
/// RHEL 9), or the scan cannot tell, the install `RUN` runs
/// `systemd-sysusers` on the creating packages' files, once each and
/// sorted: after the last package transaction, before the cleanup and
/// before any directory command that names the account. On a fleet as on
/// a single host.
#[test]
fn package_sysusers_applied_where_rpm_does_not() {
    let cases: [(&str, Step); 4] = [
        ("RHEL 9 base", |f| f.rpm_version(RHEL9_RPM)),
        ("no rpm version in the base facts", Fixture::no_base_rpm),
        ("no baseline", Fixture::no_baseline),
        ("fleet on a RHEL 9 base", |f| {
            f.rpm_version(RHEL9_RPM).fleet()
        }),
    ];
    for (case, base) in cases {
        let e = base(package_sysusers_fixture()).export();
        let lines: Vec<&str> = e.containerfile.lines().collect();
        let at = |pred: &dyn Fn(&str) -> bool, what: &str| {
            lines
                .iter()
                .position(|l| pred(l))
                .unwrap_or_else(|| panic!("{case}: no {what}:\n{}", e.containerfile))
        };
        let sysusers = at(&|l| l == PACKAGE_SYSUSERS_LINE, "package sysusers line");
        let install = at(&|l| l.contains("dnf install -y"), "dnf install");
        let cleanup = at(&|l| l == "    && dnf clean all \\", "cleanup");
        let directory = at(
            &|l| l.contains("install -d -o appsvc") && l.contains("/etc/appsvc"),
            "install -d of /etc/appsvc",
        );
        assert!(
            install < sysusers && sysusers < cleanup && sysusers < directory,
            "{case}:\n{}",
            e.containerfile
        );
        assert_eq!(
            e.containerfile.matches("appsvc.conf").count(),
            1,
            "{case}: appsvc.conf named once:\n{}",
            e.containerfile
        );
        assert!(e.sysusers.is_empty(), "{case}: {:?}", e.sysusers);
    }
}

/// On a base whose rpm applies sysusers.d at install (4.19, RHEL 10),
/// the install `RUN` names no sysusers.d file.
#[test]
fn package_sysusers_not_applied_where_rpm_does() {
    for (case, base) in [
        ("RHEL 10 base", (|f| f) as Step),
        ("fleet on a RHEL 10 base", Fixture::fleet),
    ] {
        let e = base(package_sysusers_fixture()).export();
        e.assert_declares_nothing(case);
    }
}

/// `appsvc` and `appgrp`, declared by the sysusers.d file `file` that
/// `appsvc-server` ships and the build installs, on a RHEL 9 base; the
/// directory `/etc/appsvc` is made at `appsvc:appgrp`.
fn package_sysusers_file_named(file: &str) -> Fixture {
    Fixture::new()
        .rpm_version(RHEL9_RPM)
        .appsvc()
        .declared_by(true, "appsvc", file)
        .declared_by(false, "appgrp", file)
        .package(
            APPSVC_PACKAGE,
            &[&format!("/usr/lib/sysusers.d/{file}")],
            Reach::Installed,
        )
        .dir(
            "/etc/appsvc",
            named("appsvc", APPSVC_UID),
            named("appgrp", APPGRP_GID),
        )
        .appsvc_file()
}

/// A sysusers.d file name a bare shell word cannot hold is named quoted,
/// so its account is still created where rpm does not apply the file.
#[test]
fn package_sysusers_file_name_is_quoted() {
    let e = package_sysusers_file_named("x;y $z.conf").export();
    assert!(
        e.has_line("    && systemd-sysusers '/usr/lib/sysusers.d/x;y $z.conf' \\"),
        "{}",
        e.containerfile
    );
    assert!(e.sysusers.is_empty(), "{:?}", e.sysusers);
}

/// A sysusers.d file name holding a line break cannot stand in a
/// Containerfile line. Where rpm does not apply the file, nothing the
/// build runs creates the account, so it is declared like one nothing
/// creates; where rpm applies it, the package still creates it.
#[test]
fn package_sysusers_file_name_with_a_line_break() {
    let file = "app\nsvc.conf";
    let e = package_sysusers_file_named(file).export();
    assert_eq!(
        e.sysusers.keys().map(String::as_str).collect::<Vec<_>>(),
        ["00-appgrp.conf", "00-appsvc.conf"],
        "{}",
        e.containerfile
    );
    assert!(
        !e.containerfile.contains("&& systemd-sysusers"),
        "{}",
        e.containerfile
    );
    assert!(
        !e.containerfile.contains("svc.conf'"),
        "{}",
        e.containerfile
    );

    let e = package_sysusers_file_named(file)
        .rpm_version(RHEL10_RPM)
        .export();
    e.assert_declares_nothing("RHEL 10 base");
}

/// With no package transaction, a package in the base that declares an
/// account the base lacks still has its file applied on an old rpm: the
/// line opens the `RUN` that stands where the install would end, before
/// `verify-base.sh` and the directory commands.
#[test]
fn package_sysusers_applied_without_an_install() {
    let mut f = Fixture::new()
        .rpm_version(RHEL9_RPM)
        .appsvc()
        .appsvc_from_package(Reach::Base)
        .declared_by(false, "appgrp", "appsvc.conf")
        .dir(
            "/etc/appsvc",
            named("appsvc", APPSVC_UID),
            named("appgrp", APPGRP_GID),
        )
        .appsvc_file();
    f.snap
        .rpm
        .as_mut()
        .expect("an rpm section")
        .packages_added
        .clear();
    let e = f.export();
    assert!(
        !e.containerfile.contains("dnf install"),
        "{}",
        e.containerfile
    );
    let sysusers = e.at("RUN systemd-sysusers /usr/lib/sysusers.d/appsvc.conf \\");
    assert!(
        sysusers < e.at("bash /tmp/verify-base.sh")
            && sysusers < e.at("install -d -o appsvc -g appgrp -m 00750 /etc/appsvc"),
        "{}",
        e.containerfile
    );
    assert!(e.sysusers.is_empty(), "{:?}", e.sysusers);

    let e = f.rpm_version(RHEL10_RPM).export();
    e.assert_declares_nothing("RHEL 10 base");
}
