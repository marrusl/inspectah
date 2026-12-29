//! Collector-driven systemd unit hosts and the scan path they run through.
//!
//! A [`UnitHost`] describes a host's units as `systemctl list-unit-files`
//! lists them, its preset rules, the unit files under `/etc/systemd/system`
//! and the vendor directory, any other file under `/etc`, and who owns
//! each vendor file. [`scan`] runs the real RPM, config, units and
//! scheduled-task inspectors over it through the scan command's own calls
//! (`collect()`, `validate`, `redact`), and the remaining functions carry
//! the snapshot to every later surface: a JSON reload, the rendered export, a refine
//! session loaded from the scan tarball, and that session's export.
//!
//! Shared by `crates/cli/tests` and, through `#[path]`, by other test
//! crates, so it imports only crates every such target has:
//! `inspectah-core`, `inspectah-collect`, `inspectah-pipeline`,
//! `inspectah-refine`, `tempfile` and `serde_json`.

// Each test target that includes this module uses a different subset of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::scheduled::ScheduledTasksInspector;
use inspectah_collect::inspectors::units::UnitsInspector;
use inspectah_core::baseline::{BaselineData, BaselinePackageEntry};
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::{ExecResult, Executor};
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::traits::renderer::RenderContext;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::system::SourceSystem;
use inspectah_pipeline::collect::collect;
use inspectah_pipeline::redaction::{RedactOptions, redact};
use inspectah_pipeline::render;
use inspectah_pipeline::render::safety::shell_word;
use inspectah_pipeline::render::tarball::create_tarball;
use inspectah_pipeline::validate::validate;
use inspectah_refine::session::RefineSession;

/// The administrator's unit directory.
pub const ETC_UNIT_DIR: &str = "/etc/systemd/system";
/// The directory packages install unit files into.
pub const VENDOR_UNIT_DIR: &str = "/usr/lib/systemd/system";
/// The one preset file the host's rules are written to.
const PRESET_FILE: &str = "/usr/lib/systemd/system-preset/90-default.preset";

/// The `rpm -qa` query the RPM inspector lists packages with.
const RPM_QA: &str = "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n";
/// The `rpm -qa` query the RPM inspector lists owned paths with: a
/// `@@<package>` line, then one owned path per line.
const RPM_FILE_OWNERSHIP: &str = "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]";
/// The `rpm -qa` query the RPM and config inspectors list `%ghost` paths
/// with; this host has none.
const RPM_FILE_FLAGS: &str =
    "rpm -qa --queryformat [%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\\n]";
/// The query the units inspector asks a vendor unit file's owner with,
/// before the path.
const RPM_QF: &str = "rpm -qf --queryformat %{NAME}\n";
/// The query the RPM inspector reads each package's source repo with,
/// before the package names.
const DNF_SOURCE_REPO: &str = "dnf repoquery --installed --queryformat";
/// The repo every [`UnitHost::package`] is installed from.
const PACKAGE_REPO: &str = "appstream";
/// The query the RPM inspector lists user-installed packages with.
const DNF_USERINSTALLED: &str = "dnf repoquery --userinstalled --queryformat %{name}.%{arch}\n";
/// The query the RPM inspector reads the added packages' requires,
/// recommends and supplements with, before the package names: a
/// `@@<package>` line, then one tagged dependency per line.
const RPM_DEPS: &str = "rpm -q --queryformat @@%{NAME}\\n[R\\t%{REQUIRENAME}\\n][W\\t%{RECOMMENDNAME}\\n][S\\t%{SUPPLEMENTNAME}\\n]";
/// The query the RPM inspector resolves those dependencies with: one
/// `name.arch<TAB>flags<TAB>version<TAB>capability` line per provide of
/// every installed package.
/// The dnf fallback's dependency query, before the package id.
const DNF_REQUIRES: &str =
    "dnf repoquery --requires --resolve --recursive --installed --queryformat %{name}.%{arch}\n";

const RPM_PROVIDES_INDEX: &str = "rpm -qa --queryformat [%{=NAME}.%{=ARCH}\\t%{PROVIDEFLAGS}\\t%{PROVIDEVERSION}\\t%{PROVIDENAME}\\n]";
/// The `bash` every host has installed, as `rpm -qa` lists it.
const BASH_VERSION: &str = "5.2.26";
const BASH_RELEASE: &str = "3.el9";
/// The listing the units inspector reads unit states from.
const LIST_UNIT_FILES: &str = "systemctl list-unit-files --no-pager";
/// The `list-unit-files` header systemd 252 (RHEL 9) prints. Newer
/// releases name the third column `PRESET`; the parser reads neither name.
const LIST_UNIT_FILES_HEADER: &str =
    "UNIT FILE                                  STATE           VENDOR PRESET";
/// Unit file states `systemctl list-unit-files` prints no preset for,
/// writing `-` in the column instead.
const STATES_WITHOUT_PRESET: &[&str] = &["alias", "static", "generated", "transient"];
/// The path a `/dev/null` mask resolves to.
const DEV_NULL: &str = "/dev/null";
/// The hostname the scan tarball is packed under.
pub const TARBALL_PREFIX: &str = "unit-host";

/// A host for the scan path, built over [`MockExecutor`].
///
/// Every registered path is listed in its parent directory, up to a
/// top-level directory, so the `/etc` walk and the units scan find it.
///
/// `MockExecutor::read_file` does not follow links, while the real
/// executor's does. [`build`](UnitHost::build) therefore registers, at each
/// link's own path, what a real read there returns: the final target's
/// content, or `""` for `/dev/null`.
///
/// A unit listed `enabled` has the links `systemctl enable` makes for it,
/// read from the `WantedBy=`, `RequiredBy=` and `Alias=` lines of its unit
/// file and of the drop-ins in its own `.d` under both unit directories,
/// unless the host already has a link to it under `/etc/systemd/system`
/// that a test placed itself. A unit whose files name no link gets none,
/// so the scan reads it as having no install state.
///
/// Ownership has one source: [`vendor_unit`](UnitHost::vendor_unit) with an
/// owner records the file in the RPM database the RPM inspector reads, and
/// the units inspector's `rpm -qf` for that file answers with the same
/// package. A vendor unit with no owner is "not owned by any package".
#[derive(Debug, Default)]
pub struct UnitHost {
    files: BTreeMap<String, String>,
    file_errors: BTreeMap<String, std::io::ErrorKind>,
    links: BTreeMap<String, String>,
    /// Hard links, each to a registered file.
    hard_links: BTreeMap<String, String>,
    link_errors: BTreeMap<String, std::io::ErrorKind>,
    dirs: BTreeMap<String, BTreeSet<String>>,
    /// Directories whose listing fails part way, each with the entries
    /// the failed iteration leaves out.
    partial_listings: BTreeMap<String, BTreeSet<String>>,
    /// `(name, state)` rows of `systemctl list-unit-files`.
    units: Vec<(String, String)>,
    /// Preset rules, one per line, first match wins.
    presets: Vec<String>,
    /// Owned paths by package, for both ownership queries.
    rpm_owned: BTreeMap<String, Vec<String>>,
    /// Every vendor unit file, for the `rpm -qf` answers.
    vendor_units: BTreeSet<String>,
    /// Installed packages besides `bash`, as `rpm -qa` lists them.
    packages: Vec<String>,
    /// The base image's packages, when the scan has a baseline.
    base_packages: Vec<String>,
    /// What `rpm -Va` prints and its exit code, when not a clean verify.
    rpm_va: Option<(String, i32)>,
    /// Source repos that differ from `appstream`, by package.
    package_repos: BTreeMap<String, String>,
    /// The leaf classification answers, when the host gives any. Without
    /// them every dependency query fails and the scan has no leaf data.
    classification: Option<Classification>,
    /// Installed packages of an architecture other than `x86_64`.
    other_arches: Vec<OtherArch>,
    /// What `dnf repolist --enabled -q` lists, when the host answers it.
    enabled_repos: Option<Vec<String>>,
    /// `(name, repo)` lines `dnf repoquery --available` prints.
    available: Vec<(String, String)>,
    /// The host's `/etc/os-release`, when not RHEL 9.4.
    os_release: Option<OsRelease>,
    /// The base image the scan was pointed at with `--base-image` and its
    /// `/etc/os-release`, when not the one the host's release resolves to.
    base: Option<(String, OsRelease)>,
    /// Other commands, each by its full key, with what it prints.
    commands: Vec<(String, String)>,
}

/// An installed package of an architecture other than `x86_64`
/// ([`UnitHost::package_arch`]).
#[derive(Debug)]
struct OtherArch {
    name: String,
    arch: String,
    repo: String,
    /// The capabilities it provides besides its name.
    caps: Vec<String>,
}

/// What the RPM inspector's leaf classification reads.
#[derive(Debug, Default)]
struct Classification {
    /// `dnf repoquery --userinstalled`, by package name; `None` when the
    /// query fails.
    userinstalled: Option<Vec<String>>,
    /// The capabilities each package requires, as `rpm -q` lists them.
    requires: BTreeMap<String, Vec<String>>,
    /// The capabilities each package recommends, as `rpm -q` lists them.
    recommends: BTreeMap<String, Vec<String>>,
    /// The capabilities each package provides besides its own name.
    provides: BTreeMap<String, Vec<String>>,
    /// rpm's dependency query fails, so the scan falls back to
    /// `dnf repoquery --requires --resolve --recursive`.
    dnf_deps: bool,
}

impl Classification {
    /// Every installed package `name` needs, directly or through what it
    /// needs, as `dnf repoquery --requires --resolve --recursive` lists
    /// them: each capability resolved to every installed package that
    /// provides it (its own name, or one [`UnitHost::provides`] adds), the
    /// package itself left out.
    fn recursive_needs(&self, name: &str, packages: &[String]) -> BTreeSet<String> {
        let provides = |pkg: &str, cap: &str| {
            pkg == cap
                || self
                    .provides
                    .get(pkg)
                    .is_some_and(|caps| caps.iter().any(|c| c == cap))
        };
        let mut found: BTreeSet<String> = BTreeSet::new();
        let mut stack = vec![name.to_owned()];
        while let Some(pkg) = stack.pop() {
            for cap in self.requires.get(&pkg).into_iter().flatten() {
                for provider in packages.iter().filter(|p| provides(p, cap)) {
                    if provider != name && found.insert(provider.clone()) {
                        stack.push(provider.clone());
                    }
                }
            }
        }
        found
    }
}

impl UnitHost {
    /// A host with the RPM prerequisites, an empty `/etc/systemd/system`,
    /// an empty vendor unit directory and no preset rule.
    pub fn new() -> Self {
        let mut host = Self::default();
        host.dirs.insert("/etc".into(), BTreeSet::new());
        host.dir(ETC_UNIT_DIR).dir(VENDOR_UNIT_DIR)
    }

    /// `systemctl list-unit-files` lists `name` in `state` (`enabled`,
    /// `disabled`, `masked`, `static`, ...).
    pub fn unit(mut self, name: &str, state: &str) -> Self {
        self.units.push((name.into(), state.into()));
        self
    }

    /// An installed `x86_64` package named `name`, listed by `rpm -qa`
    /// and installed from the `appstream` repo, so it is not repo-less.
    pub fn package(mut self, name: &str) -> Self {
        self.packages.push(name.into());
        self
    }

    /// A package the base image ships, installed on the host as
    /// [`package`](UnitHost::package) installs it. The scan then records a
    /// baseline, so refine sorts the host's other added packages into its
    /// Site tier rather than Investigate. `bash`, which every host already
    /// has, is only added to the base image.
    pub fn base_package(mut self, name: &str) -> Self {
        self.base_packages.push(name.into());
        if name == "bash" {
            return self;
        }
        self.package(name)
    }

    /// A package only the target image ships: in the baseline, and not
    /// installed on the source host, so nothing the scan reads there says
    /// what it provides.
    pub fn target_only_package(mut self, name: &str) -> Self {
        self.base_packages.push(name.into());
        self
    }

    /// An installed package `name.arch`, of an architecture other than
    /// `x86_64`, installed from `repo` and providing the capabilities
    /// `caps` besides its name. Its name may also be installed as `x86_64`
    /// ([`package`](UnitHost::package) or
    /// [`base_package`](UnitHost::base_package)).
    pub fn package_arch(mut self, name: &str, arch: &str, repo: &str, caps: &[&str]) -> Self {
        self.other_arches.push(OtherArch {
            name: name.into(),
            arch: arch.into(),
            repo: repo.into(),
            caps: caps.iter().map(|c| (*c).to_owned()).collect(),
        });
        self
    }

    /// An installed `x86_64` package named `name`, installed from `repo`.
    pub fn package_from(mut self, name: &str, repo: &str) -> Self {
        self.package_repos.insert(name.into(), repo.into());
        self.package(name)
    }

    /// `dnf repolist --enabled -q` lists the section ids `ids`, so the
    /// repo-less pass can tell a package's repo from a disabled one.
    pub fn enabled_repos(mut self, ids: &[&str]) -> Self {
        self.enabled_repos = Some(ids.iter().map(|i| (*i).to_owned()).collect());
        self
    }

    /// The host runs distro `id` at `version_id` (`/etc/os-release`'s
    /// `ID` and `VERSION_ID`), not RHEL 9.4.
    pub fn os(mut self, id: &str, version_id: &str) -> Self {
        self.os_release = Some(OsRelease {
            id: id.into(),
            version_id: version_id.into(),
            ..Default::default()
        });
        self
    }

    /// The host's `/etc/os-release` is `os`, `ID_LIKE` and all.
    pub fn os_release(mut self, os: OsRelease) -> Self {
        self.os_release = Some(os);
        self
    }

    /// The scan runs with `--base-image image_ref`, a base whose
    /// `/etc/os-release` is `release`: how a host whose distro has no
    /// mapped bootc base (an EL rebuild) is scanned.
    pub fn base_image(mut self, image_ref: &str, release: OsRelease) -> Self {
        self.base = Some((image_ref.into(), release));
        self
    }

    /// `dnf repoquery --available` lists `name` as served by `repo`.
    pub fn available(mut self, name: &str, repo: &str) -> Self {
        self.available.push((name.into(), repo.into()));
        self
    }

    /// `dnf repoquery --userinstalled` lists `names`, so the scan
    /// classifies leaves. Every other installed package is auto.
    pub fn userinstalled(mut self, names: &[&str]) -> Self {
        self.classification.get_or_insert_default().userinstalled =
            Some(names.iter().map(|n| (*n).to_owned()).collect());
        self
    }

    /// `dnf repoquery --userinstalled` fails, so the scan classifies from
    /// the dependency graph alone.
    pub fn userinstalled_unavailable(mut self) -> Self {
        self.classification.get_or_insert_default().userinstalled = None;
        self
    }

    /// `name` requires the capabilities `needs`, as `rpm -q` lists its
    /// requires. Every installed package provides its own name, so a
    /// package name is a capability only it provides unless another one
    /// [`provides`](UnitHost::provides) it too. Turns on leaf
    /// classification.
    pub fn requires(mut self, name: &str, needs: &[&str]) -> Self {
        self.classification
            .get_or_insert_default()
            .requires
            .insert(name.into(), needs.iter().map(|n| (*n).to_owned()).collect());
        self
    }

    /// `name` recommends the capabilities `wants`, as `rpm -q` lists its
    /// weak dependencies. dnf installs a provider when it can and skips
    /// one it cannot. Turns on leaf classification.
    pub fn recommends(mut self, name: &str, wants: &[&str]) -> Self {
        self.classification
            .get_or_insert_default()
            .recommends
            .insert(name.into(), wants.iter().map(|n| (*n).to_owned()).collect());
        self
    }

    /// rpm's dependency query fails, so the scan resolves dependencies with
    /// `dnf repoquery --requires --resolve --recursive --installed`, which
    /// answers every installed package a package needs, transitively, from
    /// the plain capabilities [`requires`](UnitHost::requires) names. That
    /// route cannot tell one provider from several. Turns on leaf
    /// classification.
    pub fn rpm_deps_unavailable(mut self) -> Self {
        self.classification.get_or_insert_default().dnf_deps = true;
        self
    }

    /// The installed package `name` also provides the capability `cap`.
    /// Turns on leaf classification.
    pub fn provides(mut self, name: &str, cap: &str) -> Self {
        self.classification
            .get_or_insert_default()
            .provides
            .entry(name.into())
            .or_default()
            .push(cap.into());
        self
    }

    /// The target the scan resolves from the host's `/etc/os-release`,
    /// or the [`base_image`](UnitHost::base_image) it was given.
    pub fn target(&self) -> inspectah_core::baseline::TargetImageIdentity {
        if let Some((image_ref, _)) = &self.base {
            return inspectah_core::baseline::TargetImageIdentity {
                image_ref: image_ref.clone(),
                strategy: inspectah_core::baseline::ResolutionStrategy::CliOverride,
            };
        }
        inspectah_core::test_support::target_for(
            &self.os_release.clone().unwrap_or_else(base_release),
        )
    }

    /// The baseline the scan collects against: the base image's packages.
    /// When the host names none, the base ships [`DEFAULT_BASE_PACKAGES`]
    /// and every package that owns a file on the host but was not
    /// installed there with [`package`](UnitHost::package).
    pub fn baseline(&self) -> BaselineData {
        let defaults: Vec<String> = DEFAULT_BASE_PACKAGES
            .iter()
            .map(|p| p.to_string())
            .chain(
                self.rpm_owned
                    .keys()
                    .filter(|p| !self.packages.contains(p))
                    .cloned(),
            )
            .collect();
        let names = if self.base_packages.is_empty() {
            &defaults
        } else {
            &self.base_packages
        };
        BaselineData {
            image_digest: "sha256:0000".into(),
            packages: names
                .iter()
                .map(|name| {
                    let (version, release) = if name == "bash" {
                        (BASH_VERSION, BASH_RELEASE)
                    } else {
                        ("1.0", "1.el9")
                    };
                    (
                        format!("{name}.x86_64"),
                        BaselinePackageEntry {
                            name: name.clone(),
                            epoch: None,
                            version: version.into(),
                            release: release.into(),
                            arch: "x86_64".into(),
                        },
                    )
                })
                .collect(),
            extracted_at: "2026-11-14T00:00:00Z".into(),
            // The base given, else one of the host's own release, as the
            // scan requires.
            release: self
                .base
                .as_ref()
                .map(|(_, release)| release.clone())
                .or_else(|| self.os_release.clone())
                .unwrap_or_else(base_release),
            accounts: Default::default(),
            paths: Default::default(),
            installs_weak_deps: true,
            locale: Default::default(),
            selinux: Default::default(),
        }
    }

    /// A preset rule (`enable foo.service`, `disable *`), after the
    /// earlier ones.
    pub fn preset(mut self, rule: &str) -> Self {
        self.presets.push(rule.into());
        self
    }

    /// `rpm -Va` prints `stdout` and exits with `exit_code`: a report of
    /// modified files exits 1, and a failed run exits with anything else.
    /// Without it, every file verifies.
    pub fn rpm_va(mut self, stdout: &str, exit_code: i32) -> Self {
        self.rpm_va = Some((stdout.into(), exit_code));
        self
    }

    /// A unit file under `/etc/systemd/system`.
    pub fn etc_unit(self, name: &str, content: &str) -> Self {
        self.file(&format!("{ETC_UNIT_DIR}/{name}"), content)
    }

    /// A unit file under the vendor directory, owned by `owner` when given.
    pub fn vendor_unit(mut self, name: &str, content: &str, owner: Option<&str>) -> Self {
        let path = format!("{VENDOR_UNIT_DIR}/{name}");
        self.vendor_units.insert(path.clone());
        if let Some(owner) = owner {
            self.rpm_owned
                .entry(owner.into())
                .or_default()
                .push(path.clone());
        }
        self.file(&path, content)
    }

    /// A regular file anywhere, listed in its directory, that `owner`'s
    /// RPM database entry lists, as a package that ships a file under
    /// `/etc` records it.
    pub fn owned_file(mut self, path: &str, content: &str, owner: &str) -> Self {
        self.rpm_owned
            .entry(owner.into())
            .or_default()
            .push(path.into());
        self.file(path, content)
    }

    /// A symlink anywhere, listed in its directory, that `owner`'s RPM
    /// database entry lists, as a package that ships a link records it.
    pub fn owned_link(mut self, path: &str, target: &str, owner: &str) -> Self {
        self.rpm_owned
            .entry(owner.into())
            .or_default()
            .push(path.into());
        self.link(path, target)
    }

    /// `systemctl mask`: a link from `/etc/systemd/system/<name>` to
    /// `/dev/null`.
    pub fn mask(self, name: &str) -> Self {
        self.link(&format!("{ETC_UNIT_DIR}/{name}"), DEV_NULL)
    }

    /// A regular file anywhere, listed in its directory.
    pub fn file(mut self, path: &str, content: &str) -> Self {
        self.list(path);
        self.files.insert(path.into(), content.into());
        self
    }

    /// A file, listed in its directory, whose read fails with `kind`
    /// (`InvalidData` for content that is not UTF-8 or is over the size cap).
    pub fn file_error(mut self, path: &str, kind: std::io::ErrorKind) -> Self {
        self.list(path);
        self.file_errors.insert(path.into(), kind);
        self
    }

    /// A symlink, listed in its directory. A real read of `path` follows
    /// it, so the build registers that content at `path` as well.
    pub fn link(mut self, path: &str, target: &str) -> Self {
        self.list(path);
        self.links.insert(path.into(), target.into());
        self
    }

    /// `path` as a hard link of the registered file `target`, listed in
    /// its directory.
    pub fn hard_link(mut self, path: &str, target: &str) -> Self {
        self.list(path);
        self.hard_links.insert(path.into(), target.into());
        self
    }

    /// A path, listed in its directory, whose link read fails with `kind`,
    /// and so does any resolution of a chain through it, as on a host where
    /// the link cannot be read.
    pub fn link_error(mut self, path: &str, kind: std::io::ErrorKind) -> Self {
        self.list(path);
        self.link_errors.insert(path.into(), kind);
        self
    }

    /// A directory, listed in its parent, empty unless files are added.
    pub fn dir(mut self, path: &str) -> Self {
        self.list(path);
        self.dirs.entry(path.into()).or_default();
        self
    }

    /// The listing of the directory `dir` fails part way, as a real
    /// directory iteration can, after leaving out `hidden`: `read_dir`
    /// returns the other entries and `read_dir_strict` fails.
    pub fn partial_listing(mut self, dir: &str, hidden: &str) -> Self {
        self.partial_listings
            .entry(dir.into())
            .or_default()
            .insert(hidden.into());
        self
    }

    /// The command `key` (`cmd` and its arguments, space-joined) exits 0
    /// printing `stdout`, for a command no other method answers.
    pub fn command(mut self, key: &str, stdout: &str) -> Self {
        self.commands.push((key.into(), stdout.into()));
        self
    }

    /// The executor the inspectors run over.
    pub fn build(mut self) -> MockExecutor {
        self.add_enable_links();
        let mut ownership = String::from("@@bash\n/usr/bin/bash\n");
        for (package, paths) in &self.rpm_owned {
            ownership.push_str(&format!("@@{package}\n"));
            for path in paths {
                ownership.push_str(&format!("{path}\n"));
            }
        }

        let mut listing = format!("{LIST_UNIT_FILES_HEADER}\n");
        for (name, state) in &self.units {
            let preset = if STATES_WITHOUT_PRESET.contains(&state.as_str()) {
                "-"
            } else {
                self.preset_for(name)
            };
            listing.push_str(&format!("{name} {state} {preset}\n"));
        }
        listing.push_str(&format!("\n{} unit files listed.\n", self.units.len()));

        let presets: String = self.presets.iter().map(|r| format!("{r}\n")).collect();
        let installed: String =
            std::iter::once(format!("0:bash-{BASH_VERSION}-{BASH_RELEASE}.x86_64"))
                .chain(
                    self.packages
                        .iter()
                        .map(|name| format!("0:{name}-1.0-1.el9.x86_64")),
                )
                .chain(
                    self.other_arches
                        .iter()
                        .map(|o| format!("0:{}-1.0-1.el9.{}", o.name, o.arch)),
                )
                .map(|nevra| format!("{nevra}\n"))
                .collect();
        // One `name arch repo` line per installed package. Another
        // architecture's line comes first, as dnf may list it: the
        // inspector keeps each architecture's own repo whatever the order.
        let source_repos: String = self
            .other_arches
            .iter()
            .map(|o| format!("{} {} {}\n", o.name, o.arch, o.repo))
            .chain(self.packages.iter().map(|name| {
                let repo = self
                    .package_repos
                    .get(name)
                    .map_or(PACKAGE_REPO, String::as_str);
                format!("{name} x86_64 {repo}\n")
            }))
            .collect();
        let this = self.file(PRESET_FILE, &presets);

        let rpm_va = match &this.rpm_va {
            Some((stdout, exit_code)) => ExecResult {
                stdout: stdout.clone(),
                exit_code: *exit_code,
                ..Default::default()
            },
            None => ok(""),
        };
        let mut mock = MockExecutor::new()
            .with_command(RPM_QA, ok(&installed))
            .with_command("rpm -Va", rpm_va)
            .with_command(RPM_FILE_OWNERSHIP, ok(&ownership))
            .with_command(RPM_FILE_FLAGS, ok(""))
            .with_command(LIST_UNIT_FILES, ok(&listing))
            .with_command_prefix(DNF_SOURCE_REPO, ok(&source_repos))
            // The refresh finishes, so the repo-less pass runs its
            // metadata queries.
            .with_command("dnf makecache", ok("Metadata cache created.\n"));
        for (key, stdout) in &this.commands {
            mock = mock.with_command(key, ok(stdout));
        }
        if let Some(ids) = &this.enabled_repos {
            let listing: String = std::iter::once("repo id    repo name\n".to_owned())
                .chain(ids.iter().map(|id| format!("{id}    {id}\n")))
                .collect();
            mock = mock.with_command("dnf -C repolist --enabled -q", ok(&listing));
        }
        if !this.available.is_empty() {
            let lines: String = this
                .available
                .iter()
                .map(|(name, repo)| format!("{name} {repo}\n"))
                .collect();
            mock = mock.with_command_prefix("dnf -C repoquery --available", ok(&lines));
        }
        if let Some(classification) = &this.classification {
            let userinstalled = match &classification.userinstalled {
                Some(names) => ok(&names
                    .iter()
                    .map(|n| format!("{n}.x86_64\n"))
                    .collect::<String>()),
                None => ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            };
            let named: BTreeSet<&String> = classification
                .requires
                .keys()
                .chain(classification.recommends.keys())
                .collect();
            let deps: String = named
                .into_iter()
                .map(|name| {
                    let tagged = |tag: &str, map: &BTreeMap<String, Vec<String>>| -> String {
                        map.get(name)
                            .into_iter()
                            .flatten()
                            .map(|cap| format!("{tag}\t{cap}\n"))
                            .collect()
                    };
                    format!(
                        "@@{name}\n{}{}",
                        tagged("R", &classification.requires),
                        tagged("W", &classification.recommends)
                    )
                })
                .collect();
            let provides: String = std::iter::once("bash")
                .chain(this.packages.iter().map(String::as_str))
                .flat_map(|name| {
                    let extra = classification.provides.get(name).into_iter().flatten();
                    std::iter::once(name)
                        .chain(extra.map(String::as_str))
                        .map(move |cap| format!("{name}.x86_64\t0\t\t{cap}\n"))
                })
                .chain(this.other_arches.iter().flat_map(|o| {
                    std::iter::once(&o.name)
                        .chain(&o.caps)
                        .map(move |cap| format!("{}.{}\t0\t\t{cap}\n", o.name, o.arch))
                }))
                .collect();
            mock = mock
                .with_command(DNF_USERINSTALLED, userinstalled)
                .with_command(RPM_PROVIDES_INDEX, ok(&provides));
            if classification.dnf_deps {
                let failed = ExecResult {
                    exit_code: 1,
                    ..Default::default()
                };
                mock = mock.with_command_prefix(RPM_DEPS, failed);
                for name in &this.packages {
                    let needs: String = classification
                        .recursive_needs(name, &this.packages)
                        .iter()
                        .map(|dep| format!("{dep}.x86_64\n"))
                        .collect();
                    mock = mock.with_command(&format!("{DNF_REQUIRES} {name}.x86_64"), ok(&needs));
                }
            } else {
                mock = mock.with_command_prefix(RPM_DEPS, ok(&deps));
            }
        }
        // One answer per vendor file: a batch query over several files is
        // unregistered, so the inspector falls back to these.
        for path in &this.vendor_units {
            let owner = this
                .rpm_owned
                .iter()
                .find(|(_, paths)| paths.contains(path))
                .map(|(package, _)| package);
            let answer = match owner {
                Some(package) => ok(&format!("{package}\n")),
                None => ExecResult {
                    stdout: format!("file {path} is not owned by any package\n"),
                    exit_code: 1,
                    ..Default::default()
                },
            };
            mock = mock.with_command(&format!("{RPM_QF} {path}"), answer);
        }
        for (dir, entries) in &this.dirs {
            let hidden = this.partial_listings.get(dir);
            mock = mock.with_dir(
                dir,
                entries
                    .iter()
                    .filter(|e| hidden.is_none_or(|h| !h.contains(*e)))
                    .map(String::as_str)
                    .collect(),
            );
        }
        for dir in this.partial_listings.keys() {
            mock = mock.with_dir_iteration_error(dir, std::io::ErrorKind::Other);
        }
        for (path, content) in &this.files {
            mock = mock.with_file(path, content);
        }
        for (path, kind) in &this.file_errors {
            mock = mock.with_file_error(path, *kind);
        }
        for (path, target) in &this.hard_links {
            mock = mock.with_hard_link(path, target);
        }
        for (path, target) in &this.links {
            mock = mock.with_link(path, target);
        }
        for (path, kind) in &this.link_errors {
            mock = mock.with_link_error(path, *kind);
        }
        // What a real read of each link returns, now that every link is
        // registered and chains resolve.
        let mut through_files: Vec<(String, String)> = Vec::new();
        for path in this.links.keys() {
            let Ok(target) = mock.resolve_final_target(Path::new(path)) else {
                continue;
            };
            let target = target.to_str().expect("UTF-8 path");
            if target == DEV_NULL {
                through_files.push((path.clone(), String::new()));
            } else if let Some(content) = this.files.get(target) {
                through_files.push((path.clone(), content.clone()));
            }
        }
        for (path, content) in through_files {
            mock = mock.with_file(&path, &content);
        }
        mock
    }

    /// The links `systemctl enable` makes for every unit listed `enabled`
    /// that has no link under `/etc/systemd/system` yet.
    fn add_enable_links(&mut self) {
        let enabled: Vec<String> = self
            .units
            .iter()
            .filter(|(_, state)| state == "enabled")
            .map(|(name, _)| name.clone())
            .collect();
        for name in enabled {
            if self.has_admin_link(&name) {
                continue;
            }
            for (dir, parent) in self.install_links(&name) {
                let link = match dir {
                    Some(suffix) => format!("{ETC_UNIT_DIR}/{parent}{suffix}/{name}"),
                    None => format!("{ETC_UNIT_DIR}/{parent}"),
                };
                let target = self.unit_file_path(&name);
                self.list(&link);
                self.links.insert(link, target);
            }
        }
    }

    /// Whether a link under `/etc/systemd/system` names `name`: one in a
    /// dependency directory, or an alias to it.
    fn has_admin_link(&self, name: &str) -> bool {
        self.links.iter().any(|(path, target)| {
            let Some(rest) = path.strip_prefix(&format!("{ETC_UNIT_DIR}/")) else {
                return false;
            };
            match rest.split_once('/') {
                Some((_, link)) => link == name,
                None => target.rsplit('/').next() == Some(name) && rest != name,
            }
        })
    }

    /// The unit file `systemctl enable` links `name` to.
    fn unit_file_path(&self, name: &str) -> String {
        let etc = format!("{ETC_UNIT_DIR}/{name}");
        if self.files.contains_key(&etc) {
            etc
        } else {
            format!("{VENDOR_UNIT_DIR}/{name}")
        }
    }

    /// The links `enable` makes for `name`, as (dependency directory
    /// suffix or `None` for an alias, parent or alias name), read from its
    /// unit file and then its own `.d` drop-ins (non-hidden `.conf` files)
    /// in file-name order. An empty `WantedBy=`, `Alias=` or `RequiredBy=`
    /// clears the values before it; an empty `RequiredBy=` after a value is
    /// not modeled as the `Undetermined` section the scan reads.
    fn install_links(&self, name: &str) -> Vec<(Option<&'static str>, String)> {
        let mut texts = vec![
            self.files
                .get(&self.unit_file_path(name))
                .cloned()
                .unwrap_or_default(),
        ];
        let mut drop_ins: BTreeMap<String, String> = BTreeMap::new();
        for root in [VENDOR_UNIT_DIR, ETC_UNIT_DIR] {
            let prefix = format!("{root}/{name}.d/");
            for (path, text) in &self.files {
                // The drop-ins systemd reads: `.conf` files, not hidden.
                let Some(file) = path
                    .strip_prefix(&prefix)
                    .filter(|file| file.ends_with(".conf") && !file.starts_with('.'))
                else {
                    continue;
                };
                drop_ins.insert(file.to_owned(), text.clone());
            }
        }
        texts.extend(drop_ins.into_values());
        let (mut wanted, mut required, mut aliases) = (Vec::new(), Vec::new(), Vec::new());
        for text in &texts {
            let mut in_install = false;
            // systemd ends a line at a lone CR as well as at LF.
            for line in text.split(['\n', '\r']).map(str::trim) {
                if line.starts_with('[') {
                    in_install = line == "[Install]";
                    continue;
                }
                let Some((key, value)) = line.split_once('=').filter(|_| in_install) else {
                    continue;
                };
                let list = match key.trim() {
                    "WantedBy" => &mut wanted,
                    "RequiredBy" => &mut required,
                    "Alias" => &mut aliases,
                    _ => continue,
                };
                if value.trim().is_empty() {
                    list.clear();
                }
                list.extend(value.split_whitespace().map(str::to_owned));
            }
        }
        let wants = wanted.into_iter().map(|p| (Some(".wants"), p));
        let requires = required.into_iter().map(|p| (Some(".requires"), p));
        wants
            .chain(requires)
            .chain(aliases.into_iter().map(|a| (None, a)))
            .collect()
    }

    /// The preset column systemd prints for `name`: the first matching
    /// rule's action, `enabled` when no rule matches (systemd's default).
    fn preset_for(&self, name: &str) -> &'static str {
        let action = self.presets.iter().find_map(|rule| {
            let (action, pattern) = rule.split_once(char::is_whitespace)?;
            glob_matches(pattern.trim(), name).then_some(action)
        });
        match action {
            Some("disable") => "disabled",
            Some("ignore") => "ignored",
            _ => "enabled",
        }
    }

    /// List `path` in its parent directory, and each ancestor in its own,
    /// up to a top-level directory.
    fn list(&mut self, path: &str) {
        let mut child = Path::new(path);
        while let Some(parent) = child.parent() {
            if parent == Path::new("/") {
                break;
            }
            let name = child
                .file_name()
                .and_then(|name| name.to_str())
                .expect("a host path is absolute UTF-8");
            self.dirs
                .entry(parent.to_str().expect("UTF-8 path").to_string())
                .or_default()
                .insert(name.to_string());
            child = parent;
        }
    }
}

/// Whether `name` matches a preset pattern, with `*` and `?` as
/// `fnmatch` reads them.
fn glob_matches(pattern: &str, name: &str) -> bool {
    let mut rest_of_pattern = pattern.chars();
    match rest_of_pattern.next() {
        None => name.is_empty(),
        Some('*') => name
            .char_indices()
            .map(|(i, _)| i)
            .chain([name.len()])
            .any(|i| glob_matches(rest_of_pattern.as_str(), &name[i..])),
        Some(wanted) => {
            let mut rest_of_name = name.chars();
            match rest_of_name.next() {
                Some(c) if wanted == '?' || wanted == c => {
                    glob_matches(rest_of_pattern.as_str(), rest_of_name.as_str())
                }
                _ => false,
            }
        }
    }
}

/// A token planted in [`continued_mount_host`]'s unit file, in a line
/// that reads like a second `Where=` but continues the `What=` value.
pub const CONTINUED_MOUNT_TOKEN: &str = "mount-secret-91c2";
/// The one unit [`continued_mount_host`] has.
pub const CONTINUED_MOUNT_UNIT: &str = "srv-data.mount";
/// The mount point systemd reads from [`continued_mount_host`]'s unit.
pub const CONTINUED_MOUNT_POINT: &str = "/srv/data";

/// A host with one local mount unit, enabled, whose `What=` ends in a
/// backslash, so the next line, `Where=/opt/token=<token>`, is the rest of
/// the `What=` value as systemd reads it. The token belongs to the mount
/// source; the unit's mount point is [`CONTINUED_MOUNT_POINT`].
pub fn continued_mount_host() -> UnitHost {
    UnitHost::new()
        .unit(CONTINUED_MOUNT_UNIT, "enabled")
        .preset("disable *")
        .etc_unit(
            CONTINUED_MOUNT_UNIT,
            &format!(
                "[Unit]\nDescription=Data volume\n\n[Mount]\n\
                 Where={CONTINUED_MOUNT_POINT}\n\
                 What=https://files.example/volume?\\\n\
                 Where=/opt/token={CONTINUED_MOUNT_TOKEN}\n\
                 Options=nofail\n\n\
                 [Install]\nWantedBy=multi-user.target\n"
            ),
        )
}

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

/// Base image packages every host's base ships: every bootc base ships
/// `systemd`, so the units the host's own systemd provides are in the
/// image.
const DEFAULT_BASE_PACKAGES: &[&str] = &["systemd"];

/// The release the base image reports, as the scan reads its
/// `/etc/os-release`: RHEL 9.4, the release a unit host runs by default.
fn base_release() -> OsRelease {
    OsRelease {
        name: "Red Hat Enterprise Linux".into(),
        version: "9.4 (Plow)".into(),
        version_id: "9.4".into(),
        id: "rhel".into(),
        pretty_name: "Red Hat Enterprise Linux 9.4 (Plow)".into(),
        ..Default::default()
    }
}

/// A package-based source running `os`, RHEL 9.4 when `None`.
fn pkg_source(os: Option<OsRelease>) -> SourceSystem {
    SourceSystem::PackageBased {
        os_release: os.unwrap_or_else(|| OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.4".into(),
            id: "rhel".into(),
            ..Default::default()
        }),
    }
}

/// `collect()` then `validate`: the scan command's first two calls, with
/// the RPM, config, units and scheduled-task inspectors. The snapshot is
/// not redacted yet.
pub fn scan_unredacted(host: UnitHost) -> InspectionSnapshot {
    scan_collected(host).0
}

/// [`scan_unredacted`], with the executor the inspectors ran over, for a
/// test that runs the scan's later passes.
fn scan_collected(host: UnitHost) -> (InspectionSnapshot, MockExecutor) {
    let baseline = host.baseline();
    let target = host.target();
    let source = pkg_source(host.os_release.clone());
    let exec = host.build();
    let inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(UnitsInspector::new()),
        Box::new(ScheduledTasksInspector::new()),
    ];
    let collected = collect(
        &source,
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectors,
        &target,
        &baseline,
        &NullProgress,
        &AtomicBool::new(false),
    );
    let mut snapshot = validate(collected)
        .expect("the snapshot validates")
        .state
        .snapshot;
    // Every scan records its target and base.
    crate::own_base::give_own_base(&mut snapshot);
    (snapshot, exec)
}

/// The scan path: `collect()` then `validate` then `redact`, the three
/// calls the scan command makes, in its order, then the two passes
/// `finish_scan` runs after redaction that a snapshot needs to load: the
/// defaults (`decide_host`, which writes the machine-state class's) and
/// the repo ownership pass. The rest of `finish_scan`, the dnf cache pass
/// and the hidden-character warnings, is [`scan_finished`]'s.
pub fn scan(host: UnitHost) -> InspectionSnapshot {
    let mut snapshot = scan_unredacted(host);
    redact(&mut snapshot, &RedactOptions::default());
    inspectah_pipeline::defaults::decide_host(&mut snapshot);
    inspectah_core::repo_ownership::settle_repo_ownership(&mut snapshot);
    snapshot
}

/// The whole scan path: `collect()`, `validate`, `redact`, then
/// `finish_scan` over the same host, as the scan command runs them.
pub fn scan_finished(host: UnitHost) -> InspectionSnapshot {
    let (mut snapshot, exec) = scan_collected(host);
    redact(&mut snapshot, &RedactOptions::default());
    inspectah_pipeline::orchestrate::finish_scan(&mut snapshot, &exec);
    snapshot
}

/// `orchestrate::run_pipeline` over `host`, the scan sequence in one call:
/// the same inspectors, the host's baseline, its export rendered into a
/// tempdir.
pub fn run_pipeline(host: UnitHost) -> InspectionSnapshot {
    let source = pkg_source(host.os_release.clone());
    let baseline = host.baseline();
    let target = host.target();
    let exec = host.build();
    let inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(UnitsInspector::new()),
        Box::new(ScheduledTasksInspector::new()),
    ];
    let out = tempfile::tempdir().expect("tempdir");
    let dir = out.path().join("export");
    std::fs::create_dir_all(&dir).expect("the export directory");
    inspectah_pipeline::orchestrate::run_pipeline(
        &source,
        &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
        &inspectors,
        (&target, &baseline),
        &dir,
        "host",
    )
    .expect("the pipeline runs")
    .0
}

/// The whole scan path with `--no-redaction`: `collect()`, `validate`,
/// the snapshot marked raw, then `finish_scan` over the same host.
pub fn scan_finished_raw(host: UnitHost) -> InspectionSnapshot {
    let (mut snapshot, exec) = scan_collected(host);
    snapshot.redaction_state = Some(inspectah_core::types::redaction::RedactionState::Raw);
    inspectah_pipeline::orchestrate::finish_scan(&mut snapshot, &exec);
    snapshot
}

/// The snapshot as written and loaded again: serialized, then through
/// `InspectionSnapshot::load`, the path every consumer reads.
pub fn reload(snap: &InspectionSnapshot) -> InspectionSnapshot {
    let snap = &crate::own_base::with_own_base(snap.clone());
    let json = serde_json::to_string(snap).expect("the snapshot serializes");
    InspectionSnapshot::load(&json).expect("the written snapshot loads")
}

/// The scan's export tree, as `render_all` writes it, in a directory of
/// the same type [`export_session`] returns, so one helper reads both.
pub fn render_export(snap: &InspectionSnapshot) -> inspectah_pipeline::staging::StagingDir {
    let snap = &crate::own_base::with_own_base(snap.clone());
    let dir = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    render::render_all(snap, &RenderContext { target: None }, dir.path()).expect("render");
    dir
}

/// A refine session loaded from the scan's tarball: rendered, packed and
/// opened the way `inspectah refine` opens it.
pub fn session(snap: &InspectionSnapshot) -> RefineSession {
    let snap = &crate::own_base::with_own_base(snap.clone());
    let tree = render_export(snap);
    let packed = tempfile::tempdir().expect("tempdir");
    let tarball = packed.path().join("scan.tar.gz");
    create_tarball(
        tree.path(),
        &tarball,
        TARBALL_PREFIX,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
    )
    .expect("the scan tarball packs");
    inspectah_refine::tarball::from_tarball(&tarball).expect("refine opens the scan")
}

/// Every `systemctl` instruction in `containerfile`: each non-comment
/// instruction joined with its `\` continuation lines, kept when it runs
/// `systemctl`, wherever in the file it is.
pub fn systemctl_instructions(containerfile: &str) -> Vec<String> {
    let mut instructions = Vec::new();
    let mut current = String::new();
    for line in containerfile.lines() {
        if current.is_empty() && line.trim_start().starts_with('#') {
            continue;
        }
        let line = line.trim_end();
        current.push_str(line.trim_end_matches('\\'));
        current.push(' ');
        if !line.ends_with('\\') {
            let instruction = std::mem::take(&mut current);
            if instruction.contains("systemctl") {
                instructions.push(instruction);
            }
        }
    }
    if current.contains("systemctl") {
        instructions.push(current);
    }
    instructions
}

/// Whether a `systemctl <verb> --` command in `containerfile` names
/// `unit` as one of its operands after `--`, quoted when it needs it. The
/// unit state section's `RUN` joins its commands with `&&`.
pub fn acts(containerfile: &str, verb: &str, unit: &str) -> bool {
    let prefix = format!("systemctl {verb} -- ");
    let operand = shell_word(unit);
    systemctl_instructions(containerfile).iter().any(|i| {
        i.trim()
            .trim_start_matches("RUN ")
            .split(" && ")
            .any(|command| {
                command
                    .trim()
                    .strip_prefix(&prefix)
                    .is_some_and(|operands| operands.split_whitespace().any(|w| w == operand))
            })
    })
}

/// Whether `unit`'s name appears in no `systemctl` instruction of
/// `containerfile`, whatever the verb and in any form.
pub fn in_no_systemctl_instruction(containerfile: &str, unit: &str) -> bool {
    systemctl_instructions(containerfile)
        .iter()
        .all(|i| !i.contains(unit))
}

/// `session` exported at its current generation, unpacked with the
/// tarball's top-level directory stripped, so the tree has the layout
/// [`render_export`] writes. The tree is removed when the returned
/// directory drops, read-only directories included.
pub fn export_session(session: &RefineSession) -> inspectah_pipeline::staging::StagingDir {
    let packed = tempfile::tempdir().expect("tempdir");
    let tarball = packed.path().join("export.tar.gz");
    session
        .export_plan(session.generation())
        .expect("the generation matches")
        .render(&tarball)
        .expect("the export writes");
    // Extracted as `inspectah build` extracts it.
    let tree = inspectah_pipeline::staging::StagingDir::new().expect("staging");
    inspectah_pipeline::build::extract_context(
        &tarball,
        &inspectah_pipeline::archive::ArchiveLimits::SCAN,
        &tree,
    )
    .expect("the export unpacks");
    tree
}
