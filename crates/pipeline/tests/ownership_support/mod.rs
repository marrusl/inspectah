//! Collector-produced hosts for the carried-file ownership contract
//! (spec § 10.1).
//!
//! A [`Host`] describes a host's files with their owner, group and mode,
//! its account databases, its `rpm` answers, its `/var` directories and
//! its ACL and capability tools. [`scan`] runs the real inspectors over
//! it through the calls `inspectah scan` makes, in its order: one account
//! index and one ownership recorder, `collect_shared`, `validate`,
//! `redact`, the unmanaged walk into the same recorder, then
//! `finish_ownership` and `finish_scan`. No ownership section is built
//! by hand.
//!
//! [`matrix_snapshots`] is every snapshot the contract matrix builds. Shared by the
//! pipeline's `ownership_contract_test` and, through `#[path]`, by the
//! refine crate's `ownership_parity_test`, so it imports only crates both
//! test targets have: `inspectah-core`, `inspectah-collect`,
//! `inspectah-pipeline`, `tempfile`, `tar`, `flate2` and `serde_json`.

// Each test target that includes this module uses a different subset of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use inspectah_collect::accounts::index_host_accounts;
use inspectah_collect::executor::mock::MockExecutor;
use inspectah_collect::inspectors::config::ConfigInspector;
use inspectah_collect::inspectors::containers::ContainersInspector;
use inspectah_collect::inspectors::nonrpm::scan_unmanaged_files;
use inspectah_collect::inspectors::rpm::RpmInspector;
use inspectah_collect::inspectors::storage::StorageInspector;
use inspectah_collect::inspectors::units::UnitsInspector;
use inspectah_collect::inspectors::users::{UserGroupOptions, UsersGroupsInspector};
use inspectah_core::aggregate::merge_snapshots;
use inspectah_core::baseline::{BasePath, BaselineData, BaselinePackageEntry};
use inspectah_core::machine_state::ScreenedExecutor;
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::snapshot::InspectionSnapshot;
use inspectah_core::traits::executor::{ExecResult, Executor};
use inspectah_core::traits::inspector::Inspector;
use inspectah_core::traits::progress::NullProgress;
use inspectah_core::types::Disposition;
use inspectah_core::types::destination::Destination;
use inspectah_core::types::nonrpm::FileType;
use inspectah_core::types::os::OsRelease;
use inspectah_core::types::ownership::Mode;
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::users::LocalUserDelivery;
use inspectah_pipeline::collect::{collect_shared, finish_ownership};
use inspectah_pipeline::orchestrate::finish_scan;
use inspectah_pipeline::redaction::engine::redact_unmanaged_link_targets;
use inspectah_pipeline::redaction::{RedactOptions, redact};
use inspectah_pipeline::validate::validate;

/// The `rpm -qa` query the RPM inspector lists packages with.
const RPM_QA: &str = "rpm -qa --queryformat %{EPOCH}:%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n";
/// The `rpm -qa` query the RPM inspector lists owned paths with.
const RPM_FILE_OWNERSHIP: &str = "rpm -qa --queryformat @@%{NAME}\\n[%{FILENAMES}\\n]";
/// The query the unmanaged and ELF walks read RPM ownership with: every
/// owned path, one per line after its file state.
const OWNED_SET_QUERY: &str = "rpm --query --all --qf [%{FILESTATES} %{FILENAMES}\\n]";
/// The `rpm -qa` query the config inspector lists `%ghost` files with.
const RPM_FILE_FLAGS: &str =
    "rpm -qa --queryformat [%{=NAME} %{FILEFLAGS:fflags} %{FILENAMES:shescape}\\n]";
/// Mtime of every unmanaged file: after the install date, so the walk
/// keeps it.
const MTIME: u64 = 1_700_000_000;
/// The owner read bit an unprivileged test needs to copy a payload.
const OWNER_READ: u32 = 0o400;
/// The type bits `stat` reports for a regular file.
const S_IFREG: u32 = 0o100_000;
/// The type bits `stat` reports for a directory.
const S_IFDIR: u32 = 0o040_000;
/// The `/var` parents the storage collector lists directories under.
const VAR_FIND: &str = "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty";
/// The query the RPM inspector reads each package's source repository
/// with, and the repository every package here came from.
const SOURCE_REPO_QUERY: &str = "dnf repoquery --installed --queryformat";
const SOURCE_REPO: &str = "vendor";
/// `systemctl list-unit-files` on the host: the one unit a drop-in names
/// (T23).
const UNIT_FILES: &str =
    "UNIT FILE STATE PRESET\napp.service disabled disabled\n\n1 unit files listed.\n";
/// Where the scan reads the hostname from when `/etc/hostname` is absent.
const KERNEL_HOSTNAME: &str = "/proc/sys/kernel/hostname";
/// The carried roots the ACL and capability detections run on.
const DETECTION_ROOTS: [&str; 3] = ["/etc", "/opt", "/usr/local"];

/// One file on the host: content, permission bits and owner ids.
#[derive(Debug, Clone)]
struct HostFile {
    content: String,
    mode: u32,
    uid: u32,
    gid: u32,
}

/// What a detection tool answers on one root.
#[derive(Debug, Clone)]
pub enum Tool {
    /// The tool is not installed: exit 127.
    Absent,
    /// The tool runs and prints `stdout`, exiting `exit_code` with
    /// `stderr`.
    Runs {
        stdout: String,
        stderr: String,
        exit_code: i32,
    },
}

/// A host for the scan path, built over [`MockExecutor`].
#[derive(Debug, Clone, Default)]
pub struct Host {
    /// The scan's hostname, distinct per host so an aggregate can merge.
    hostname: String,
    files: BTreeMap<String, HostFile>,
    /// Directories with permission bits and owner ids, where they depart
    /// from `0755 root:root`.
    dir_meta: BTreeMap<String, (u32, u32, u32)>,
    dirs: BTreeMap<String, BTreeSet<String>>,
    /// Paths whose `stat` and `lstat` fail while reads succeed.
    metadata_errors: BTreeSet<String>,
    /// Symlinks, with the owner ids of the link itself.
    links: BTreeMap<String, (String, u32, u32)>,
    dangling_links: BTreeMap<String, (String, u32, u32)>,
    /// Installed packages as `rpm -qa` lists them.
    packages: Vec<String>,
    rpm_owned: BTreeMap<String, Vec<String>>,
    rpm_va: Vec<(String, String)>,
    /// `rpm -Va` lines for directories: flags and path, no file marker.
    rpm_va_dirs: Vec<(String, String)>,
    /// Packaged paths the file-flags query lists as `%ghost`.
    ghosts: BTreeSet<String>,
    /// The base image's directories and directory links, as baseline
    /// extraction records them.
    base_paths: BTreeMap<String, BasePath>,
    /// `getent passwd` and `getent group` enumerations, beyond the
    /// local files.
    directory_passwd: Vec<String>,
    directory_group: Vec<String>,
    /// `/var/lib` directories with `stat -c '%04a %u %g %U %G'` output,
    /// or `None` where `stat` fails.
    var_dirs: Vec<(String, Option<String>)>,
    getfacl: BTreeMap<String, Tool>,
    getcap: BTreeMap<String, Tool>,
    /// Unmanaged files, whose payloads the export bundles from a host
    /// root on disk.
    unmanaged: BTreeSet<String>,
    preserve_password_hashes: bool,
}

impl Host {
    /// An empty host named `hostname`, with `root` in its account files.
    pub fn new(hostname: &str) -> Self {
        let mut host = Self {
            hostname: hostname.into(),
            ..Self::default()
        };
        host.dirs.insert("/etc".into(), BTreeSet::new());
        host.dirs.insert("/opt".into(), BTreeSet::new());
        host.dirs.insert("/usr/local".into(), BTreeSet::new());
        host
    }

    /// A regular file at `path` with `content`, `mode` and owner ids.
    pub fn file(mut self, path: &str, content: &str, mode: u32, uid: u32, gid: u32) -> Self {
        self.list(path);
        self.files.insert(
            path.into(),
            HostFile {
                content: content.into(),
                mode,
                uid,
                gid,
            },
        );
        self
    }

    /// An unmanaged file under `/opt` or `/usr/local`: a [`file`](Self::file)
    /// the unmanaged walk finds and the export bundles.
    pub fn unmanaged(self, path: &str, mode: u32, uid: u32, gid: u32) -> Self {
        let mut host = self.file(path, "payload\n", mode, uid, gid);
        host.unmanaged.insert(path.into());
        host
    }

    /// A directory with `mode` and owner ids, listed in its parent.
    pub fn dir(mut self, path: &str, mode: u32, uid: u32, gid: u32) -> Self {
        self.list(path);
        self.dirs.entry(path.into()).or_default();
        self.dir_meta.insert(path.into(), (mode, uid, gid));
        self
    }

    /// `stat` and `lstat` of `path` fail with `EACCES`; reads succeed.
    pub fn stat_fails(mut self, path: &str) -> Self {
        self.metadata_errors.insert(path.into());
        self
    }

    /// A symlink at `path` to `target`, the link itself owned by the ids.
    pub fn link(mut self, path: &str, target: &str, uid: u32, gid: u32) -> Self {
        self.list(path);
        self.links.insert(path.into(), (target.into(), uid, gid));
        self
    }

    /// A symlink whose target does not exist.
    pub fn dangling_link(mut self, path: &str, target: &str, uid: u32, gid: u32) -> Self {
        self.list(path);
        self.dangling_links
            .insert(path.into(), (target.into(), uid, gid));
        self
    }

    /// An installed package, `name-version-release.arch`, owning `paths`.
    pub fn package(mut self, nvra: &str, paths: &[&str]) -> Self {
        self.packages.push(format!("0:{nvra}"));
        let name = package_name(nvra);
        let owned = self.rpm_owned.entry(name).or_default();
        owned.extend(paths.iter().map(|p| p.to_string()));
        self
    }

    /// `rpm -Va` reports directory `path` with `flags` (`.M.......`,
    /// `.....UG..`): its owner, group or mode differs from the package's.
    pub fn directory_differs(mut self, path: &str, flags: &str) -> Self {
        self.rpm_va_dirs.push((flags.into(), path.into()));
        self
    }

    /// The package that owns `path` lists it as `%ghost`.
    pub fn ghost(mut self, path: &str) -> Self {
        self.ghosts.insert(path.into());
        self
    }

    /// The base image holds `path` as a real directory with `mode` and
    /// owner ids.
    pub fn base_dir(mut self, path: &str, mode: u16, uid: u32, gid: u32) -> Self {
        self.base_paths.insert(
            path.into(),
            BasePath::Directory {
                mode: Mode::new(mode).expect("a mode"),
                uid,
                gid,
            },
        );
        self
    }

    /// The base image holds `path` as a link to the directory `target`.
    pub fn base_link(mut self, path: &str, target: &str) -> Self {
        self.base_paths.insert(
            path.into(),
            BasePath::DirectoryLink {
                target: target.into(),
            },
        );
        self
    }

    /// `rpm -Va` reports `path` modified (`S.5....T.`) as a config file.
    pub fn modified_config(mut self, path: &str) -> Self {
        self.rpm_va.push(("S.5....T.".into(), path.into()));
        self
    }

    /// A `getent passwd` line NSS answers from a directory service: not
    /// in `/etc/passwd`.
    pub fn directory_user(mut self, line: &str) -> Self {
        self.directory_passwd.push(line.into());
        self
    }

    /// A `getent group` line NSS answers from a directory service.
    pub fn directory_group(mut self, line: &str) -> Self {
        self.directory_group.push(line.into());
        self
    }

    /// A `/var/lib` directory the storage collector finds, with its
    /// `stat -c '%04a %u %g %U %G'` output, or `None` where `stat` fails.
    pub fn var_dir(mut self, path: &str, stat: Option<&str>) -> Self {
        self.var_dirs.push((path.into(), stat.map(Into::into)));
        self
    }

    /// What `getfacl` answers on `root`; unset roots: not installed.
    pub fn getfacl(mut self, root: &str, tool: Tool) -> Self {
        self.getfacl.insert(root.into(), tool);
        self
    }

    /// What `getcap` answers on `root`; unset roots: not installed.
    pub fn getcap(mut self, root: &str, tool: Tool) -> Self {
        self.getcap.insert(root.into(), tool);
        self
    }

    /// Scan with `--preserve-password-hashes`.
    pub fn preserve_password_hashes(mut self) -> Self {
        self.preserve_password_hashes = true;
        self
    }

    /// The scan's hostname.
    pub fn hostname(&self) -> &str {
        &self.hostname
    }

    /// The executor the inspectors run over.
    pub fn executor(&self) -> MockExecutor {
        let mut file_flags = String::new();
        let mut ownership = String::new();
        // Never empty: an empty owned set reads as unknown ownership and
        // skips the unmanaged walk, as on a host whose rpmdb is missing.
        let mut owned_set = String::from("0 /usr/bin/bash\n");
        for (package, paths) in &self.rpm_owned {
            ownership.push_str(&format!("@@{package}\n"));
            for path in paths {
                ownership.push_str(&format!("{path}\n"));
                owned_set.push_str(&format!("0 {path}\n"));
                let quoted = path.replace('\'', r"'\''");
                let flags = if self.rpm_va.iter().any(|(_, p)| p == path) {
                    "c"
                } else if self.ghosts.contains(path) {
                    "g"
                } else {
                    ""
                };
                file_flags.push_str(&format!("{package} {flags} '{quoted}'\n"));
            }
        }
        let rpm_va: String = self
            .rpm_va
            .iter()
            .map(|(flags, path)| format!("{flags}  c {path}\n"))
            .chain(
                self.rpm_va_dirs
                    .iter()
                    .map(|(flags, path)| format!("{flags}    {path}\n")),
            )
            .collect();
        let packages: String = self.packages.iter().map(|p| format!("{p}\n")).collect();
        // Every package came from the vendor repository, so the packages
        // block installs it.
        let from_repo: String = self
            .packages
            .iter()
            .map(|p| {
                let nvra = p.trim_start_matches("0:");
                let arch = nvra.rsplit('.').next().expect("an arch");
                format!("{} {arch} {SOURCE_REPO}\n", package_name(nvra))
            })
            .collect();

        let passwd = self.local_file("/etc/passwd");
        let group = self.local_file("/etc/group");
        let getent_passwd = format!("{passwd}{}", lines(&self.directory_passwd));
        let getent_group = format!("{group}{}", lines(&self.directory_group));

        let mut mock = MockExecutor::new()
            .with_command(RPM_QA, ok(&packages))
            .with_command(RPM_FILE_OWNERSHIP, ok(&ownership))
            .with_command(OWNED_SET_QUERY, ok(&owned_set))
            .with_command(RPM_FILE_FLAGS, ok(&file_flags))
            .with_command("rpm -Va", ok(&rpm_va))
            .with_command_prefix(SOURCE_REPO_QUERY, ok(&from_repo))
            .with_file(KERNEL_HOSTNAME, &format!("{}\n", self.hostname))
            .with_command("getent passwd", ok(&getent_passwd))
            .with_command("getent group", ok(&getent_group))
            .with_command_prefix("getent passwd ", failed(2, ""))
            .with_command_prefix("getent group ", failed(2, ""))
            .with_command("findmnt --json", ok(r#"{"filesystems": []}"#))
            .with_command("systemctl list-unit-files --no-pager", ok(UNIT_FILES))
            .with_file("/etc/fstab", "");

        // Key lookups for every account the enumerations list, by name and
        // by id, as `getent <db> <key>` answers them.
        for (db, text) in [("passwd", &getent_passwd), ("group", &getent_group)] {
            for line in text.lines() {
                let fields: Vec<&str> = line.split(':').collect();
                if fields.len() < 3 {
                    continue;
                }
                let answer = ok(&format!("{line}\n"));
                mock = mock
                    .with_command(&format!("getent {db} {}", fields[0]), answer.clone())
                    .with_command(&format!("getent {db} {}", fields[2]), answer);
            }
        }

        for root in DETECTION_ROOTS {
            for (command, args, tools) in [
                ("getfacl", "-R --skip-base --absolute-names", &self.getfacl),
                ("getcap", "-r", &self.getcap),
            ] {
                let result = match tools.get(root) {
                    None | Some(Tool::Absent) => failed(127, &format!("{command}: not found")),
                    Some(Tool::Runs {
                        stdout,
                        stderr,
                        exit_code,
                    }) => ExecResult {
                        stdout: stdout.clone(),
                        stderr: stderr.clone(),
                        exit_code: *exit_code,
                    },
                };
                mock = mock.with_command(&format!("{command} {args} {root}"), result);
            }
        }

        let found: String = self
            .var_dirs
            .iter()
            .map(|(p, _)| format!("{p}\n"))
            .collect();
        mock = mock.with_command(VAR_FIND, ok(&found));
        for (path, stat) in &self.var_dirs {
            let result = match stat {
                Some(out) => ok(&format!("{out}\n")),
                None => failed(1, "stat: cannot statx: Permission denied"),
            };
            mock = mock.with_command(&format!("stat -c %04a %u %g %U %G {path}"), result);
        }

        for (dir, entries) in &self.dirs {
            mock = mock.with_dir(dir, entries.iter().map(String::as_str).collect());
            if let Some(&(mode, uid, gid)) = self.dir_meta.get(dir) {
                mock = mock
                    .with_file_mode(dir, S_IFDIR | mode)
                    .with_owner(dir, uid, gid);
            }
        }
        for (path, file) in &self.files {
            mock = mock
                .with_file(path, &file.content)
                .with_file_mode(path, S_IFREG | file.mode)
                .with_owner(path, file.uid, file.gid);
            if self.unmanaged.contains(path) {
                let size = file.content.len();
                mock = mock.with_command(
                    &format!("stat -c %s %Y {path}"),
                    ok(&format!("{size} {MTIME}\n")),
                );
            }
        }
        for (path, (target, uid, gid)) in &self.links {
            mock = mock.with_link(path, target).with_owner(path, *uid, *gid);
        }
        for (path, (target, uid, gid)) in &self.dangling_links {
            mock = mock
                .with_dangling_link(path, target)
                .with_owner(path, *uid, *gid);
        }
        // The unmanaged walk asks `test -L` before it follows an entry.
        for (path, (target, _, _)) in self.links.iter().chain(&self.dangling_links) {
            mock = mock
                .with_command(&format!("test -L {path}"), ok(""))
                .with_command(
                    &format!("stat -c %s %Y {path}"),
                    ok(&format!("{} {MTIME}\n", target.len())),
                );
        }
        // What a real read through a link returns: the target's content,
        // or for a link to a directory, its listing and files.
        for path in self.links.keys() {
            let Ok(target) = mock.resolve_final_target(Path::new(path)) else {
                continue;
            };
            let target = target.to_str().expect("UTF-8 path").to_string();
            if let Some(file) = self.files.get(&target) {
                mock = mock.with_file(path, &file.content);
            } else if let Some(entries) = self.dirs.get(&target) {
                mock = mock.with_dir(path, entries.iter().map(String::as_str).collect());
                for name in entries {
                    if let Some(file) = self.files.get(&format!("{target}/{name}")) {
                        mock = mock.with_file(&format!("{path}/{name}"), &file.content);
                    }
                }
            }
        }
        for path in &self.metadata_errors {
            mock = mock.with_metadata_error(path, std::io::ErrorKind::PermissionDenied);
        }
        mock
    }

    /// A host root on disk holding each unmanaged file with its host
    /// mode, for the export's bundler to copy from as the scan does
    /// from `/`. The scan reads as root, which needs no read bit; the
    /// test runs unprivileged, so each payload also gets `u+r`.
    pub fn payload_root(&self) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("host root");
        for path in &self.unmanaged {
            let file = &self.files[path];
            let on_disk = root.path().join(path.trim_start_matches('/'));
            std::fs::create_dir_all(on_disk.parent().expect("parent")).expect("mkdir");
            std::fs::write(&on_disk, &file.content).expect("write payload");
            std::fs::set_permissions(
                &on_disk,
                std::fs::Permissions::from_mode(file.mode | OWNER_READ),
            )
            .expect("set mode");
        }
        for (path, (target, _, _)) in self.links.iter().chain(&self.dangling_links) {
            if !path.starts_with("/opt/") && !path.starts_with("/usr/local/") {
                continue;
            }
            let on_disk = root.path().join(path.trim_start_matches('/'));
            std::fs::create_dir_all(on_disk.parent().expect("parent")).expect("mkdir");
            std::os::unix::fs::symlink(target, &on_disk).expect("symlink");
        }
        root
    }

    /// The host's `/etc/passwd` or `/etc/group`, as registered.
    fn local_file(&self, path: &str) -> String {
        self.files
            .get(path)
            .map(|f| f.content.clone())
            .unwrap_or_default()
    }

    /// List `path` in its parent directory, and each ancestor in its own.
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

/// `name` of `name-version-release.arch`.
fn package_name(nvra: &str) -> String {
    let mut parts: Vec<&str> = nvra.rsplitn(3, '-').collect();
    parts.reverse();
    parts[0].to_string()
}

fn lines(entries: &[String]) -> String {
    entries.iter().map(|e| format!("{e}\n")).collect()
}

fn ok(stdout: &str) -> ExecResult {
    ExecResult {
        stdout: stdout.into(),
        exit_code: 0,
        ..Default::default()
    }
}

fn failed(exit_code: i32, stderr: &str) -> ExecResult {
    ExecResult {
        stderr: stderr.into(),
        exit_code,
        ..Default::default()
    }
}

/// The package-based RHEL 9.6 source every scan here runs against.
fn source() -> SourceSystem {
    SourceSystem::PackageBased {
        os_release: OsRelease {
            name: "Red Hat Enterprise Linux".into(),
            version_id: "9.6".into(),
            id: "rhel".into(),
            ..Default::default()
        },
    }
}

/// The packages the base image ships, as baseline extraction records
/// them. With a baseline, every other package is one the host added from
/// a known repository, which both the scan tarball and refine install.
const BASE_PACKAGES: [(&str, &str); 2] = [("bash", "x86_64"), ("setup", "noarch")];

/// The base image's package list.
fn baseline() -> BaselineData {
    let packages = BASE_PACKAGES
        .iter()
        .map(|(name, arch)| {
            (
                format!("{name}.{arch}"),
                BaselinePackageEntry {
                    name: (*name).into(),
                    epoch: None,
                    version: "1.0".into(),
                    release: "1.el9".into(),
                    arch: (*arch).into(),
                },
            )
        })
        .collect();
    BaselineData {
        image_digest: "sha256:0000".into(),
        packages,
        extracted_at: "2026-11-25T00:00:00Z".into(),
        release: Default::default(),
        accounts: Default::default(),
        paths: Default::default(),
        installs_weak_deps: true,
        locale: Default::default(),
        selinux: Default::default(),
    }
}

/// The snapshot `inspectah scan --include-unmanaged` writes for `host`
/// against a base image with [`BASE_PACKAGES`]: the inspectors through
/// the shared collector, validation, redaction, the unmanaged walk into
/// the same recorder, then the ownership section finished once and the
/// scan's last changes.
/// `host` scanned as an `inspectah aggregate` input: its unmanaged
/// payloads bundled from the host as the scan bundles them, so each
/// regular file carries the key of the copy its tarball would hold, and
/// each key recorded as held, as the aggregate's payload store records it.
/// A fleet merged from plain [`scan`]s holds keyless files, which ship
/// nothing (convergence spec § 6.2).
pub fn scan_bundled(host: &Host) -> InspectionSnapshot {
    let mut snap = scan(host);
    let root = host.payload_root();
    let exec = host.executor();
    let bundled = tempfile::tempdir().expect("the bundle dir");
    inspectah_pipeline::render::unmanaged::bundle_unmanaged_files(
        &mut snap,
        bundled.path(),
        root.path(),
        &ScreenedExecutor::new(&exec),
    )
    .expect("bundle");
    for row in snap.unmanaged_files.iter_mut().flat_map(|s| &mut s.items) {
        row.bytes_held = (!row.content_hash.is_empty()).then_some(true);
    }
    snap
}

pub fn scan(host: &Host) -> InspectionSnapshot {
    let exec = host.executor();
    let screened = ScreenedExecutor::new(&exec);
    let inspectors: Vec<Box<dyn Inspector>> = vec![
        Box::new(RpmInspector::new()),
        Box::new(ConfigInspector::new()),
        Box::new(UsersGroupsInspector::with_options(UserGroupOptions {
            preserve_password_hashes: host.preserve_password_hashes,
            ..Default::default()
        })),
        Box::new(StorageInspector::new()),
        Box::new(UnitsInspector::new()),
        Box::new(ContainersInspector::new()),
    ];
    let accounts = index_host_accounts(&screened);
    let ownership = OwnershipRecorder::new();
    let mut baseline = baseline();
    baseline.paths = host
        .base_paths
        .iter()
        .map(|(path, entry)| (Destination::new(path).expect("a base path"), entry.clone()))
        .collect();
    let collected = collect_shared(
        &source(),
        &screened,
        &inspectors,
        &inspectah_core::test_support::test_target(),
        &baseline,
        &NullProgress,
        &AtomicBool::new(false),
        &accounts,
        &ownership,
    );
    let mut snapshot = validate(collected)
        .expect("the snapshot validates")
        .state
        .snapshot;
    snapshot.baseline = baseline;
    // The target and the base's release, as every scan records them.
    crate::own_base::give_own_base(&mut snapshot);
    snapshot.preserved_credentials = host.preserve_password_hashes;
    redact(&mut snapshot, &RedactOptions::default());
    snapshot.unmanaged_files = Some(scan_unmanaged_files(
        &screened,
        &ownership,
        &[],
        &[],
        &mut Vec::new(),
    ));
    redact_unmanaged_link_targets(&mut snapshot);
    finish_ownership(&mut snapshot, &screened, &accounts, ownership);
    finish_scan(&mut snapshot, &screened);
    snapshot
}

// ── The matrix hosts ────────────────────────────────────────────────

/// The single host's `/etc/passwd`: system accounts below 1000, local
/// users at 1000 and above. `nogrpsvc`'s primary gid 5555 has no name
/// (T25); `svclocal`'s is a custom local group and `svcdir`'s a
/// directory group (T38); `appweird`'s home holds a space, which the
/// kickstart and blueprint refuse (T7, T37).
pub const PASSWD: &str = include_str!("../../../../testdata/fixtures/ownership/matrix/etc-passwd");

/// The single host's `/etc/group`.
pub const GROUP: &str = include_str!("../../../../testdata/fixtures/ownership/matrix/etc-group");

/// Directory accounts: NSS answers them, the local files do not hold
/// them. The first's name is no valid account name (T14).
pub const DIRECTORY_USERS: [&str; 2] = [
    "jdoe@ad.example.com:*:70001:70001::/home/jdoe:/bin/bash",
    "diruser:*:70002:70002::/home/diruser:/bin/bash",
];
pub const DIRECTORY_GROUPS: [&str; 2] = ["dirgrp:*:60001:", "dirusers:*:70002:"];

/// `appsvc.conf`, the sysusers.d file a carried package ships. It
/// declares `appsvc`, `appwork` and `appgrp`, so each plans
/// `PackageCreates` and `sysusers/` declares none of them (T17, T17a).
pub const APPSVC_SYSUSERS: &str =
    include_str!("../../../../testdata/fixtures/ownership/matrix/sysusers-appsvc.conf");

/// bind's sysusers.d file: `named` at a fixed gid.
pub const NAMED_SYSUSERS: &str =
    include_str!("../../../../testdata/fixtures/ownership/matrix/sysusers-named.conf");

/// A sysusers.d file whose name no bare shell word can hold (T13). Its
/// account, `refsvc`, still plans `PackageCreates` by the package that
/// ships it, and the install `RUN` names the file quoted.
pub const REFUSED_SYSUSERS_NAME: &str = "x;y.conf";
pub const REFUSED_SYSUSERS: &str =
    include_str!("../../../../testdata/fixtures/ownership/matrix/sysusers-refused-name.conf");

/// The ids the matrix names.
pub const ROOT: u32 = 0;
pub const NAMED: u32 = 25;
pub const REFSVC: u32 = 983;
pub const APPWORK: u32 = 984;
pub const APPSVC: u32 = 985;
pub const BATCHSVC: u32 = 986;
pub const SVCLOCAL: u32 = 987;
pub const SVCDIR: u32 = 988;
pub const NOGRPSVC: u32 = 989;
pub const APPGRP: u32 = 990;
pub const APP: u32 = 991;
pub const APPUSER: u32 = 1001;
pub const APPWEIRD: u32 = 1005;
pub const JDOE: u32 = 70001;
pub const DIRUSER: u32 = 70002;
pub const ORPHAN: u32 = 4242;
pub const ORPHAN_SETUID: u32 = 4243;

/// The quadlet unit the main host runs its container from (T39).
pub const QUADLET_PATH: &str = "/etc/containers/systemd/app.container";
pub const QUADLET_UNIT: &str = "[Container]\nImage=registry.example.com/app:1\n";

/// The `/etc` path `getcap` finds a capability on (T31).
pub const CAPABILITY_PATH: &str = "/etc/app/capable";

/// The single host every row but the aggregate ones reads. Each case's
/// files sit under a path naming its T id where the spec gives none.
pub fn main_host() -> Host {
    let mut host = Host::new("matrix-host")
        .file("/etc/passwd", PASSWD, 0o644, ROOT, ROOT)
        .file("/etc/group", GROUP, 0o644, ROOT, ROOT)
        .directory_user(DIRECTORY_USERS[0])
        .directory_user(DIRECTORY_USERS[1])
        .directory_group(DIRECTORY_GROUPS[0])
        .directory_group(DIRECTORY_GROUPS[1])
        // Packages: bind (T1), openssh-server (T3), the appsvc package
        // that declares its accounts (T17), the refused file's package
        // (T13), a vendor repository package (T22).
        .package("bash-5.1.8-9.el9.x86_64", &["/usr/bin/bash"])
        .package("setup-2.13.7-10.el9.noarch", &["/etc/passwd", "/etc/group"])
        .package("crontabs-1.11-27.el9.noarch", &["/etc/crontab"])
        .package(
            "app-1.0-1.el9.x86_64",
            &["/usr/lib/systemd/system/app.service"],
        )
        .file(
            "/usr/lib/systemd/system/app.service",
            "[Service]\nExecStart=/usr/bin/app\n",
            0o644,
            ROOT,
            ROOT,
        )
        .file(
            "/usr/lib/systemd/system-preset/90-default.preset",
            "disable *\n",
            0o644,
            ROOT,
            ROOT,
        )
        .package(
            "bind-9.16.23-18.el9.x86_64",
            &["/etc/named.conf", "/usr/lib/sysusers.d/named.conf"],
        )
        .file(
            "/usr/lib/sysusers.d/named.conf",
            NAMED_SYSUSERS,
            0o644,
            ROOT,
            ROOT,
        )
        .package(
            "openssh-server-8.7p1-38.el9.x86_64",
            &["/etc/ssh/sshd_config"],
        )
        .package(
            "appsvc-1.0-1.el9.x86_64",
            &["/usr/lib/sysusers.d/appsvc.conf"],
        )
        .package("refsvc-1.0-1.el9.x86_64", &["/usr/lib/sysusers.d/x;y.conf"])
        .package(
            "vendor-release-1.0-1.el9.noarch",
            &["/etc/yum.repos.d/vendor.repo"],
        )
        .file(
            "/usr/lib/sysusers.d/appsvc.conf",
            APPSVC_SYSUSERS,
            0o644,
            ROOT,
            ROOT,
        )
        .file(
            &format!("/usr/lib/sysusers.d/{REFUSED_SYSUSERS_NAME}"),
            REFUSED_SYSUSERS,
            0o644,
            ROOT,
            ROOT,
        )
        // T1: a modified bind config in group named.
        .file("/etc/named.conf", "options {};\n", 0o640, ROOT, NAMED)
        .modified_config("/etc/named.conf")
        // T2: a system account's directory and secret.
        .dir("/etc/appsvc", 0o750, APPSVC, APPSVC)
        .file(
            "/etc/appsvc/secret.conf",
            "key = 1\n",
            0o600,
            APPSVC,
            APPSVC,
        )
        // T3: a modified RPM config at 0600 root:root.
        .file(
            "/etc/ssh/sshd_config",
            "PermitRootLogin no\n",
            0o600,
            ROOT,
            ROOT,
        )
        .modified_config("/etc/ssh/sshd_config");
    host = host
        // T4: stat fails on a file and on a directory above another file.
        .file("/etc/t4-unread.conf", "a = 1\n", 0o640, ROOT, ROOT)
        .stat_fails("/etc/t4-unread.conf")
        .dir("/etc/t4-dir", 0o750, ROOT, ROOT)
        .stat_fails("/etc/t4-dir")
        .file("/etc/t4-dir/inner.conf", "b = 1\n", 0o644, ROOT, ROOT)
        // T5: an orphan owner with a system group, setuid set.
        .unmanaged("/opt/t5/orphan.bin", 0o4750, ORPHAN, APPGRP)
        // T6: setuid with both subjects system accounts.
        .unmanaged("/opt/app/bin/helper", 0o4750, APPSVC, APPGRP)
        // T7: six special-bit files.
        .unmanaged("/opt/t7/world", 0o4777, ROOT, ROOT)
        .unmanaged("/opt/t7/fallback", 0o4755, ORPHAN_SETUID, ROOT)
        .unmanaged("/opt/t7/local", 0o4755, APPUSER, APPUSER)
        .unmanaged("/opt/t7/local-groupw", 0o4775, APPUSER, APPUSER)
        .unmanaged("/opt/t7/directory", 0o4755, DIRUSER, DIRUSER)
        .unmanaged("/opt/t7/refused", 0o4755, APPWEIRD, APPWEIRD)
        // T8: world-writable under /etc and elsewhere.
        .file("/etc/foo.conf", "c = 1\n", 0o666, ROOT, ROOT)
        .dir("/etc/drop", 0o777, ROOT, ROOT)
        .file("/etc/drop/x.conf", "d = 1\n", 0o644, ROOT, ROOT)
        .dir("/etc/spool", 0o1777, ROOT, ROOT)
        .file("/etc/spool/y.conf", "e = 1\n", 0o644, ROOT, ROOT)
        .unmanaged("/opt/foo", 0o666, ROOT, ROOT)
        // T9: a file redaction rewrites.
        .file(
            "/etc/app.conf",
            "password = hunter2-very-secret\n",
            0o640,
            ROOT,
            APP,
        )
        // T10: a /var parent and its leaf.
        .var_dir("/var/lib/pgsql", Some("0700 26 26 postgres postgres"))
        .var_dir("/var/lib/pgsql/data", Some("0700 26 26 postgres postgres"))
        // T11, T24, T25: tmpfiles.d lines naming accounts.
        .file(
            "/etc/tmpfiles.d/app.conf",
            "d /run/app 0750 appuser appuser -\n\
             d /run/tmpsvc 0750 tmpsvc tmpgrp -\n\
             d /run/ghost 0750 ghostuser ghostgrp -\n",
            0o644,
            ROOT,
            ROOT,
        );
    host = host
        // T14: a directory name that is no valid account name.
        .unmanaged("/opt/t14/jdoe.txt", 0o640, JDOE, JDOE)
        // T15: a local user's file.
        .unmanaged("/opt/tools/report.sh", 0o750, APPUSER, APPUSER)
        // T13: the refused file's account owns a file.
        .unmanaged("/opt/t13/ref.dat", 0o640, REFSVC, REFSVC)
        // T17, T17a: the package-declared accounts own files.
        .unmanaged("/opt/t17/appsvc.dat", 0o640, APPSVC, APPSVC)
        .unmanaged("/opt/t17/appwork.dat", 0o640, APPWORK, APPGRP)
        // T18: a recorded /var directory and an unreadable one.
        .var_dir("/var/lib/app", Some("0750 985 985 appsvc appsvc"))
        .var_dir("/var/lib/t18-unread", None)
        // T20: unmanaged symlinks owned by appsvc.
        .link("/opt/t20/crontab", "/etc/crontab", APPSVC, APPSVC)
        .link("/opt/t20/rel", "../lib/x", APPSVC, APPSVC)
        .unmanaged("/opt/lib/x", 0o644, ROOT, ROOT)
        .dangling_link("/opt/t20/missing", "/opt/t20/nowhere", APPSVC, APPSVC)
        .file("/etc/crontab", "# crontab\n", 0o644, ROOT, ROOT)
        // T21: a config file under an /etc directory link whose target
        // is 0750 root:named.
        .dir("/etc/named-live", 0o750, ROOT, NAMED)
        .file("/etc/named-live/zones.conf", "zone {};\n", 0o640, ROOT, NAMED)
        .link("/etc/named.d", "/etc/named-live", ROOT, ROOT)
        // T22: an RPM-owned repository file, unmodified.
        .file(
            "/etc/yum.repos.d/vendor.repo",
            "[vendor]\nname=Vendor\nbaseurl=https://vendor.example.com/el9\nenabled=1\ngpgcheck=0\n",
            0o640,
            ROOT,
            ROOT,
        )
        // T23: a drop-in and an unowned repository file.
        .file(
            "/etc/systemd/system/app.service.d/override.conf",
            "[Service]\nNice=5\n",
            0o640,
            ROOT,
            ROOT,
        )
        .file(
            "/etc/yum.repos.d/custom.repo",
            "[custom]\nname=Custom\nbaseurl=https://custom.example.com/el9\nenabled=1\ngpgcheck=0\n",
            0o640,
            ROOT,
            ROOT,
        )
        // T26: a directory account's file and /var directory.
        .unmanaged("/opt/t26/dir.dat", 0o640, DIRUSER, DIRUSER)
        .var_dir("/var/lib/diruser", Some("0750 70002 70002 diruser dirusers"))
        // T27: SSSD configuration at its host modes.
        .dir("/etc/sssd", 0o700, ROOT, ROOT)
        .file("/etc/sssd/sssd.conf", "[sssd]\n", 0o400, ROOT, ROOT)
        .file("/etc/sssd/conf.d/a.conf", "[pam]\n", 0o600, ROOT, ROOT)
        // T40: a private directory that holds only an included link.
        .dir("/opt/t40", 0o700, ROOT, ROOT)
        .link("/opt/t40/current", "/opt/lib/x", ROOT, ROOT)
        // T39: a quadlet unit, staged apart from the config tree.
        .file(QUADLET_PATH, QUADLET_UNIT, 0o600, APPSVC, APPSVC);
    host = host
        // T28: mixed subjects.
        .unmanaged("/opt/t28/local-named", 0o640, APPUSER, NAMED)
        .unmanaged("/opt/t28/fallback-local", 0o640, ORPHAN, APPUSER)
        // T30: no owner read bit.
        .unmanaged("/opt/t30/odd", 0o040, ROOT, ROOT)
        // T32: directory special bits.
        .dir("/opt/t32/shared", 0o2775, ROOT, APPGRP)
        .unmanaged("/opt/t32/shared/f", 0o644, ROOT, ROOT)
        .dir("/opt/t32/tmp", 0o1777, ROOT, ROOT)
        .unmanaged("/opt/t32/tmp/f", 0o644, ROOT, ROOT)
        .dir("/opt/t32/lost", 0o2770, ROOT, ORPHAN)
        .unmanaged("/opt/t32/lost/f", 0o644, ROOT, ROOT)
        // T35: the narrowest and widest modes.
        .unmanaged("/opt/t35/none", 0o000, ROOT, ROOT)
        .unmanaged("/opt/t35/all", 0o7777, ROOT, ROOT)
        // T37: the refused local user owns a file.
        .unmanaged("/opt/t37/weird.dat", 0o640, APPWEIRD, APPWEIRD)
        // T38: system users whose primary group is declared with them,
        // or, local or directory, keeps them from being declared.
        .unmanaged("/opt/t38/batch.dat", 0o640, BATCHSVC, ROOT)
        .unmanaged("/opt/t38/local.dat", 0o640, SVCLOCAL, ROOT)
        .unmanaged("/opt/t38/dir.dat", 0o640, SVCDIR, ROOT)
        // T25: a system user whose primary gid has no name.
        .unmanaged("/opt/t25/nogrp.dat", 0o640, NOGRPSVC, ROOT)
        // T31: getfacl absent everywhere; getcap finds an /etc path and
        // fails on /opt.
        .file(CAPABILITY_PATH, "bin\n", 0o755, ROOT, ROOT)
        .getcap(
            "/etc",
            Tool::Runs {
                stdout: format!("{CAPABILITY_PATH} cap_net_bind_service=ep\n"),
                stderr: String::new(),
                exit_code: 0,
            },
        )
        .getcap(
            "/opt",
            Tool::Runs {
                stdout: String::new(),
                stderr: "getcap: /opt/t31: Permission denied\n".into(),
                exit_code: 1,
            },
        )
        .getcap(
            "/usr/local",
            Tool::Runs {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: 0,
            },
        );
    host
}

/// The hash `appuser` has in the preserve host's `/etc/shadow` (T36).
pub const APPUSER_HASH: &str = "$6$appsalt$AppuserHashForTheImageLayer";

/// A second host for the aggregate (T31, T37): `getfacl` runs on every
/// root and finds one `/etc` path; it has `appuser` too, with no file.
pub fn acl_host() -> Host {
    let found = |stdout: &str| Tool::Runs {
        stdout: stdout.into(),
        stderr: String::new(),
        exit_code: 0,
    };
    Host::new("matrix-acl-host")
        .file(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\nappuser:x:1001:1001::/home/appuser:/bin/bash\n",
            0o644,
            ROOT,
            ROOT,
        )
        .file(
            "/etc/group",
            "root:x:0:\nappuser:x:1001:\n",
            0o644,
            ROOT,
            ROOT,
        )
        .package("bash-5.1.8-9.el9.x86_64", &["/usr/bin/bash"])
        .package("setup-2.13.7-10.el9.noarch", &["/etc/passwd", "/etc/group"])
        .file(ACL_PATH, "f = 1\n", 0o640, ROOT, ROOT)
        .getfacl(
            "/etc",
            found(&format!("# file: {ACL_PATH}\n# owner: root\n")),
        )
        .getfacl("/opt", found(""))
        .getfacl("/usr/local", found(""))
}

/// The file the local user `appuser` owns (T15, T37).
pub const LOCAL_USER_FILE: &str = "/opt/tools/report.sh";

/// The `/etc` path the ACL host's `getfacl` finds.
pub const ACL_PATH: &str = "/etc/acl.conf";

/// One snapshot the matrix builds, and the host it was scanned from
/// where it has one (an aggregate has none).
pub struct Built {
    pub name: &'static str,
    pub snapshot: InspectionSnapshot,
    pub host: Option<Host>,
}

/// Every snapshot the matrix builds:
///
/// - `main`: the single host as scanned, `Provisioning`;
/// - `main-image`: the same snapshot with § 0's switch at `Image`;
/// - `main-without-links`: the same snapshot with the unmanaged links
///   excluded, for `inspectah build`'s extractor (T16), which refuses a
///   link whose target is absolute or holds `..` (backlog item
///   `inspectah-build-rejects-tarballs-with-unmanaged-symlinks`);
/// - `main-edited`: the same snapshot after refine's include edits:
///   `appuser`'s `include: false` (ignored on a single host, T36), the
///   modified `sshd_config` excluded, and both SSSD files excluded so
///   `/etc/sssd` is a recorded directory with nothing included (T29);
/// - `image-preserve`: the host scanned with `--preserve-password-hashes`,
///   `appuser` at `preserve`, at `Image` (T36);
/// - `acl-host`: the ACL host as scanned;
/// - `aggregate`: the ACL host and the main host merged, `appuser`
///   excluded and its file included (T31, T37).
pub fn matrix_snapshots() -> Vec<Built> {
    let host = main_host();
    let main = scan(&host);

    let mut image = main.clone();
    set_delivery(&mut image, LocalUserDelivery::Image);

    let mut no_links = main.clone();
    let unmanaged = no_links
        .unmanaged_files
        .as_mut()
        .expect("an unmanaged section");
    for item in &mut unmanaged.items {
        if item.file_type == FileType::Symlink {
            item.disposition = Disposition::excluded();
        }
    }

    let mut edited = main.clone();
    set_user(&mut edited, "appuser", "include", serde_json::json!(false));
    let config = edited.config.as_mut().expect("a config section");
    for entry in &mut config.files {
        if matches!(
            entry.path.as_str(),
            "/etc/ssh/sshd_config" | "/etc/sssd/sssd.conf" | "/etc/sssd/conf.d/a.conf"
        ) {
            entry.disposition = Disposition::excluded();
        }
    }

    let preserve_host = main_host()
        .file(
            "/etc/shadow",
            &format!("appuser:{APPUSER_HASH}:19000:0:99999:7:::\n"),
            0o000,
            ROOT,
            ROOT,
        )
        .preserve_password_hashes();
    let mut preserve = scan(&preserve_host);
    set_user(
        &mut preserve,
        "appuser",
        "password_choice",
        serde_json::json!("preserve"),
    );
    set_delivery(&mut preserve, LocalUserDelivery::Image);

    let acl = acl_host();
    let acl_snapshot = scan(&acl);
    let (aggregate, _) = merge_snapshots(vec![scan_bundled(&acl), scan_bundled(&host)], None, None)
        .unwrap_or_else(|e| panic!("the matrix hosts merge: {e:?}"));
    let mut aggregate = inspectah_pipeline::defaults::decide_fleet(aggregate);
    set_user(
        &mut aggregate,
        "appuser",
        "include",
        serde_json::json!(false),
    );
    let fleet_unmanaged = aggregate
        .unmanaged_files
        .as_mut()
        .expect("an unmanaged section");
    for item in &mut fleet_unmanaged.items {
        if item.path == LOCAL_USER_FILE {
            item.disposition = Disposition::included();
        }
    }

    vec![
        Built {
            name: "main",
            snapshot: main,
            host: Some(host.clone()),
        },
        Built {
            name: "main-image",
            snapshot: image,
            host: Some(host.clone()),
        },
        Built {
            name: "main-without-links",
            snapshot: no_links,
            host: Some(host.clone()),
        },
        Built {
            name: "main-edited",
            snapshot: edited,
            host: Some(host),
        },
        Built {
            name: "image-preserve",
            snapshot: preserve,
            host: Some(preserve_host),
        },
        Built {
            name: "acl-host",
            snapshot: acl_snapshot,
            host: Some(acl),
        },
        Built {
            name: "aggregate",
            snapshot: aggregate,
            host: None,
        },
    ]
}

/// § 0's switch, as refine's `SetLocalUserDelivery` sets it.
pub fn set_delivery(snap: &mut InspectionSnapshot, delivery: LocalUserDelivery) {
    snap.users_groups
        .as_mut()
        .expect("a users section")
        .local_user_delivery = delivery;
}

/// Set `field` on the users section's entry for `name`, as a refine edit
/// does.
pub fn set_user(snap: &mut InspectionSnapshot, name: &str, field: &str, value: serde_json::Value) {
    let users = &mut snap.users_groups.as_mut().expect("a users section").users;
    let user = users
        .iter_mut()
        .find(|u| u["name"] == name)
        .unwrap_or_else(|| panic!("no user {name}"));
    user[field] = value;
}

/// One phrase of each of § 5.8's four after-deployment items, free of
/// characters a report escapes.
pub const AFTER_DEPLOYMENT_ITEMS: [&str; 4] = [
    "takes no later image change to it",
    "stop following the image on any host with a modified or added file",
    "is reverted at the next boot",
    "Read-only on a deployed host, so the image is the only place to change them",
];

/// Every regular member of an export tarball, by its path under the
/// top-level directory: permission and special bits, and bytes.
pub type Members = BTreeMap<String, (u32, Vec<u8>)>;

/// The regular members of `tarball`.
pub fn members(tarball: &Path) -> Members {
    let file = std::fs::File::open(tarball).expect("open tarball");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut out = BTreeMap::new();
    for entry in archive.entries().expect("entries") {
        let mut entry = entry.expect("entry");
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let raw = entry.path().expect("path").to_string_lossy().to_string();
        let path = raw.split_once('/').map_or(raw.clone(), |(_, p)| p.into());
        let mode = entry.header().mode().expect("mode") & 0o7777;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
        out.insert(path, (mode, bytes));
    }
    out
}
