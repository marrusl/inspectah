use crate::executor::stderr_class;
use crate::inspectors::units::{ExecDirectoryEntry, exec_directory_entries};
use crate::rpm_ownership::try_build_rpm_owned_set;
use inspectah_core::accounts::account_ref;
use inspectah_core::traits::executor::{Executor, FileKind};
use inspectah_core::traits::inspector::{
    InspectionContext, Inspector, InspectorError, InspectorOutput,
};
use inspectah_core::traits::progress::ProgressSink;
use inspectah_core::types::completeness::{InspectorId, SectionData, SourceSystemKind};
use inspectah_core::types::finding::AdvisoryType;
use inspectah_core::types::ownership::{AccountRef, Mode, Ownership, STAT_NO_NAME};
use inspectah_core::types::redaction::{Confidence, RedactionHint};
use inspectah_core::types::storage::{
    CredentialRef, FstabEntry, LvmVolume, MountPoint, StorageSection, UnbackedVarAdvisory,
    VarDirBacking, VarDirectory,
};
use inspectah_core::types::units::{UNIT_FILE_WHITESPACE, logical_lines};
use inspectah_core::types::warnings::{Warning, WarningSeverity};
use inspectah_core::types::{Disposition, ReportAdvisory};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The file this inspector reads the host's mounts from.
pub(crate) const FSTAB_PATH: &str = "/etc/fstab";

/// The host's encrypted-volume table. It describes this host's block
/// devices, as fstab does, so it is storage's to decide. The section does
/// not parse it yet: an entry in it is recorded by no section.
pub(crate) const CRYPTTAB_PATH: &str = "/etc/crypttab";

/// The files under `/etc` this section claims. The config inspector's
/// `%ghost` branch leaves them to storage and never copies them.
pub(crate) const OWNED_ETC_FILES: &[&str] = &[FSTAB_PATH, CRYPTTAB_PATH];

/// Inspects storage configuration: fstab entries, active mount points,
/// LVM volumes, and detects credential references in mount options.
pub struct StorageInspector;

impl StorageInspector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for StorageInspector {
    fn default() -> Self {
        Self::new()
    }
}

/// Deserialization target for `findmnt --json` output.
#[derive(Deserialize)]
struct FindmntOutput {
    filesystems: Vec<FindmntEntry>,
}

#[derive(Deserialize)]
struct FindmntEntry {
    target: String,
    source: String,
    fstype: String,
    options: String,
}

/// Deserialization target for `lvs --reportformat json` output.
#[derive(Deserialize)]
struct LvsOutput {
    report: Vec<LvsReport>,
}

#[derive(Deserialize)]
struct LvsReport {
    lv: Vec<LvsEntry>,
}

#[derive(Deserialize)]
struct LvsEntry {
    lv_name: String,
    vg_name: String,
    lv_size: String,
}

impl Inspector for StorageInspector {
    fn id(&self) -> InspectorId {
        InspectorId::Storage
    }

    fn applicable_to(&self) -> &[SourceSystemKind] {
        &[SourceSystemKind::PackageBased]
    }

    fn inspect(
        &self,
        ctx: &InspectionContext<'_>,
        _progress: &dyn ProgressSink,
    ) -> Result<InspectorOutput, InspectorError> {
        let exec = ctx.executor;

        // 1. Read /etc/fstab — primary source, failure is fatal.
        let fstab_path = Path::new(FSTAB_PATH);
        let fstab_content = exec
            .read_file(fstab_path)
            .map_err(|e| InspectorError::Failed {
                reason: format!("cannot read {FSTAB_PATH}: {e}"),
            })?;

        let (fstab_entries, credential_refs, redaction_hints) = parse_fstab(&fstab_content);

        // 2. Run findmnt --json — degraded if unavailable or malformed.
        let mount_points = match collect_findmnt(exec) {
            Ok(mounts) => mounts,
            Err(reason) => {
                return Err(InspectorError::Degraded {
                    partial: Box::new(InspectorOutput {
                        section: SectionData::Storage(StorageSection {
                            fstab_entries,
                            mount_points: Vec::new(),
                            lvm_info: Vec::new(),
                            var_directories: Vec::new(),
                            credential_refs,
                            unbacked_var_advisory: None,
                        }),
                        warnings: Vec::new(),
                        redaction_hints,
                    }),
                    reason,
                });
            }
        };

        // 3. Run lvs --reportformat json — optional, proceed without.
        let lvm_info = collect_lvs(exec).unwrap_or_default();

        // 4. Discover and classify var directories.
        let (mut var_directories, mut var_warnings) = discover_var_directories(exec);
        // Unknown ownership is read as "not RPM-owned": the directories
        // fall through to Unbacked, the safe direction for one host (see
        // `detect_var_dir_backing`), and the warning says why.
        let rpm_owned = try_build_rpm_owned_set(exec).unwrap_or_else(|| {
            var_warnings.push(Warning {
                inspector: "storage".to_string(),
                message: VAR_BACKING_NO_OWNERSHIP_WARNING.to_string(),
                ..Default::default()
            });
            HashSet::new()
        });
        let tmpfiles = load_tmpfiles_index(exec);
        let units = load_unit_directory_index(exec);
        for dir in &mut var_directories {
            dir.backing = Some(detect_var_dir_backing(
                exec, &dir.path, &rpm_owned, &tmpfiles, &units,
            ));
        }

        // Collect unbacked paths for grouped advisory
        let unbacked_paths: Vec<String> = var_directories
            .iter()
            .filter(|d| d.backing == Some(VarDirBacking::Unbacked))
            .map(|d| d.path.clone())
            .collect();

        let unbacked_var_advisory = if unbacked_paths.is_empty() {
            None
        } else {
            Some(UnbackedVarAdvisory {
                disposition: Disposition::Informational {
                    advisory: Some(ReportAdvisory::new(
                        AdvisoryType::UnbackedVarDir,
                        "These /var directories have no declarative backing (tmpfiles.d, \
                     StateDirectory=, CacheDirectory=, LogsDirectory=). Consider adding \
                     tmpfiles.d entries for a more reproducible, declarative approach.",
                    )),
                },
                paths: unbacked_paths,
            })
        };

        Ok(InspectorOutput {
            section: SectionData::Storage(StorageSection {
                fstab_entries,
                mount_points,
                lvm_info,
                var_directories,
                credential_refs,
                unbacked_var_advisory,
            }),
            warnings: var_warnings,
            redaction_hints,
        })
    }
}

/// Discover non-trivial /var directories for backing analysis.
///
/// Scans /var/lib/, /var/log/, /var/cache/ up to depth 2 for non-empty
/// subdirectories, reads each one's ownership, then deduplicates: a
/// path that is a prefix of a deeper discovered path is dropped only
/// when it is `0755 root:root`.
fn discover_var_directories(exec: &dyn Executor) -> (Vec<VarDirectory>, Vec<Warning>) {
    let mut paths = Vec::new();

    for base in &["/var/lib", "/var/log", "/var/cache"] {
        let result = exec.run(
            "find",
            &[
                base,
                "-mindepth",
                "1",
                "-maxdepth",
                "2",
                "-type",
                "d",
                "!",
                "-empty",
            ],
        );
        if result.exit_code != 0 {
            continue;
        }

        for line in result.stdout.lines() {
            let path = line.trim();
            if path.is_empty() {
                continue;
            }
            paths.push(path.to_string());
        }
    }

    let mut warnings = Vec::new();
    let mut dirs: Vec<VarDirectory> = paths
        .into_iter()
        .map(|path| stat_var_directory(exec, path, &mut warnings))
        .collect();

    // Deduplicate: drop a path that is a proper prefix of another
    // discovered path when the image already reproduces it, that is when
    // it is `0755 root:root`. A parent that departs (`/var/lib/pgsql
    // 0700 postgres:postgres` above its leaf `data`) or could not be read
    // is kept as its own directory, so its ownership is not lost.
    let all_paths: Vec<String> = dirs.iter().map(|d| d.path.clone()).collect();
    dirs.retain(|d| {
        let prefix = format!("{}/", d.path);
        !(is_base_var_parent(&d.ownership)
            && all_paths.iter().any(|other| other.starts_with(&prefix)))
    });
    (dirs, warnings)
}

/// The mode of a `/var` parent the image already reproduces when it is
/// also owned `root:root`.
const BASE_VAR_PARENT_MODE: u16 = 0o755;

/// The uid and gid of `root`.
const ROOT_ID: u32 = 0;

/// Why package-created `/var` directories may read as unbacked: the RPM
/// file list could not be read, so no directory could be shown to be
/// RPM-owned.
const VAR_BACKING_NO_OWNERSHIP_WARNING: &str = "The RPM file list could not be read, so /var directories \
     were checked for tmpfiles.d and systemd backing only. Directories that a package creates \
     may be listed as having no declarative backing.";

/// Whether `ownership` is `0755 root:root`, which a parent directory may
/// be dropped for.
fn is_base_var_parent(ownership: &Ownership) -> bool {
    let is_root = |account: &AccountRef| match account {
        AccountRef::Named { id, .. } | AccountRef::Unnamed { id, .. } => *id == ROOT_ID,
    };
    matches!(
        ownership,
        Ownership::Recorded { owner, group, mode }
            if is_root(owner) && is_root(group) && mode.bits() == BASE_VAR_PARENT_MODE
    )
}

/// One discovered `/var` directory with its owner, group and mode from
/// `stat`. A failed `stat` is `Unknown` and pushes a warning.
fn stat_var_directory(
    exec: &dyn Executor,
    path: String,
    warnings: &mut Vec<Warning>,
) -> VarDirectory {
    let stat_result = exec.run("stat", &["-c", "%04a %u %g %U %G", &path]);
    if stat_result.exit_code != 0 {
        warnings.push(Warning {
            inspector: "storage".to_string(),
            message: format!(
                "Could not read ownership/mode for {}: the export writes a \
                 create-only tmpfiles.d line, so a new install makes it 0700 root:root \
                 and an existing directory keeps its owner and mode",
                path
            ),
            severity: Some(WarningSeverity::Warning),
            extra: std::collections::HashMap::new(),
        });
        // How `stat` ended and the class of its error, never its stderr.
        let reason = match stderr_class(&stat_result.stderr) {
            Some(class) => format!("stat exited {}: {class}", stat_result.exit_code),
            None => format!("stat exited {}", stat_result.exit_code),
        };
        return VarDirectory {
            path,
            backing: None,
            ownership: Ownership::Unknown { reason },
        };
    }

    // `split_whitespace`, not `splitn(5, ' ')`: the latter handed the
    // whole remainder of the output to the last field, so a `stat` that
    // printed anything after the group name put it, newlines included,
    // into the group name. A mode, two ids and two account names contain no
    // whitespace on any system that can produce them, so exactly five
    // whitespace-separated fields is what `stat` emits and anything else
    // is not parseable.
    let parts: Vec<&str> = stat_result.stdout.split_whitespace().collect();
    let ownership = stat_ownership(&parts).unwrap_or_else(|| Ownership::Unknown {
        reason: format!(
            "stat printed {:?}, not a mode, two ids and two names",
            stat_result.stdout.trim()
        ),
    });
    VarDirectory {
        path,
        backing: None,
        ownership,
    }
}

/// The ownership `stat -c '%04a %u %g %U %G'` printed, split into its
/// fields, or `None` when they do not parse. The ids are the numbers
/// `%u` and `%g` printed; a name `stat` printed as `UNKNOWN` is none.
fn stat_ownership(parts: &[&str]) -> Option<Ownership> {
    let [mode, uid, gid, user, group] = parts else {
        return None;
    };
    let host_name = |name: &str| (name != STAT_NO_NAME).then(|| name.to_string());
    Some(Ownership::Recorded {
        owner: account_ref(uid.parse().ok()?, host_name(user)),
        group: account_ref(gid.parse().ok()?, host_name(group)),
        mode: Mode::try_from(mode.to_string()).ok()?,
    })
}

/// Parse /etc/fstab content into FstabEntry list, credential refs, and redaction hints.
fn parse_fstab(content: &str) -> (Vec<FstabEntry>, Vec<CredentialRef>, Vec<RedactionHint>) {
    let mut entries = Vec::new();
    let mut cred_refs = Vec::new();
    let mut hints = Vec::new();

    for line in content.lines() {
        let line = line.trim();
        // Skip comments and empty lines
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }

        let device = parts[0].to_string();
        let mount_point = parts[1].to_string();
        let fstype = parts[2].to_string();
        let options = parts[3].to_string();

        // Detect credential references in mount options
        for opt in options.split(',') {
            if let Some(cred_path) = opt.strip_prefix("credentials=") {
                cred_refs.push(CredentialRef {
                    mount_point: mount_point.clone(),
                    credential_path: cred_path.to_string(),
                    source: "fstab".into(),
                });
                hints.push(RedactionHint {
                    path: FSTAB_PATH.into(),
                    reason: format!(
                        "credential reference in mount options for {mount_point}: {cred_path}"
                    ),
                    confidence: Some(Confidence::High),
                });
            }
            if opt.starts_with("password=") {
                hints.push(RedactionHint {
                    path: FSTAB_PATH.into(),
                    reason: format!("inline password in mount options for {mount_point}"),
                    confidence: Some(Confidence::High),
                });
            }
        }

        entries.push(FstabEntry {
            device,
            mount_point,
            fstype,
            options,
            // A mount is host state and never ships: the entry offers no
            // decision (spec § 5.3).
            disposition: Disposition::informational(),
            acknowledged: false,
            aggregate: None,
        });
    }

    (entries, cred_refs, hints)
}

/// Collect mount points from `findmnt --json`.
fn collect_findmnt(exec: &dyn Executor) -> Result<Vec<MountPoint>, String> {
    let result = exec.run("findmnt", &["--json"]);

    if !result.success() {
        return Err(format!(
            "findmnt failed with exit code {}",
            result.exit_code
        ));
    }

    let parsed: FindmntOutput = serde_json::from_str(&result.stdout)
        .map_err(|e| format!("failed to parse findmnt JSON: {e}"))?;

    Ok(parsed
        .filesystems
        .into_iter()
        .map(|fs| MountPoint {
            target: fs.target,
            source: fs.source,
            fstype: fs.fstype,
            options: fs.options,
        })
        .collect())
}

/// Collect LVM volumes from `lvs --reportformat json`.
/// Returns Ok(empty) if lvs is not available — LVM is optional.
fn collect_lvs(exec: &dyn Executor) -> Result<Vec<LvmVolume>, String> {
    let result = exec.run("lvs", &["--reportformat", "json"]);

    // lvs not available or failed — not an error, just no LVM data.
    if !result.success() {
        return Ok(Vec::new());
    }

    let parsed: LvsOutput = serde_json::from_str(&result.stdout)
        .map_err(|e| format!("failed to parse lvs JSON: {e}"))?;

    Ok(parsed
        .report
        .into_iter()
        .flat_map(|r| r.lv)
        .map(|lv| LvmVolume {
            lv_name: lv.lv_name,
            vg_name: lv.vg_name,
            lv_size: lv.lv_size,
        })
        .collect())
}

/// tmpfiles.d fragment directories, highest systemd precedence first.
///
/// A basename in an earlier directory masks the same basename in every
/// later one (`tmpfiles.d(5)`).
const TMPFILES_DIRS: [&str; 3] = ["/etc/tmpfiles.d", "/run/tmpfiles.d", "/usr/lib/tmpfiles.d"];

/// The only filename suffix systemd reads in a tmpfiles.d directory.
/// Anything else there is not a fragment and masks nothing.
const TMPFILES_SUFFIX: &str = ".conf";

/// Entry types that create a directory at exactly their own path, and so
/// are the only types that back one.
///
/// Everything else creates something other than a directory (`f`, `F`,
/// `w`, `p`, `c`, `b`, `L`, `C`), adjusts a path that already exists
/// (`z`, `Z`, `e`, `a`/`A`, `h`/`H`, `t`/`T`), or removes and exempts
/// (`r`, `R`, `x`, `X`).
const DIRECTORY_CREATING_TYPES: [char; 5] = ['d', 'D', 'v', 'q', 'Q'];

/// `rpm --query --file` template emitting one bare package name per line.
///
/// Bare `%{NAME}`, deliberately not `name.arch`: the export compares this
/// payload against `rpm.file_ownership[].package_name` and
/// `rpm.baseline_package_names`, both of which are bare by contract.
const OWNING_PACKAGE_QUERY_FORMAT: &str = "%{NAME}\\n";

/// A systemd directory directive: the `/var` prefix it provisions under,
/// the directive name, and the backing a match produces.
type DirectoryDirective = (&'static str, &'static str, fn(Vec<String>) -> VarDirBacking);

const DIRECTORY_DIRECTIVES: [DirectoryDirective; 3] = [
    ("/var/lib/", "StateDirectory", |declared_by| {
        VarDirBacking::StateDirectory { declared_by }
    }),
    ("/var/cache/", "CacheDirectory", |declared_by| {
        VarDirBacking::CacheDirectory { declared_by }
    }),
    ("/var/log/", "LogsDirectory", |declared_by| {
        VarDirBacking::LogsDirectory { declared_by }
    }),
];

/// The unit types `systemd.exec(5)` applies to, each with the section
/// systemd reads its execution settings from. These are the only units
/// that can carry a `StateDirectory=`, `CacheDirectory=` or
/// `LogsDirectory=`, and only in that section.
///
/// `.timer`, `.path` and `.target` are absent deliberately rather than
/// by oversight: they have no execution context, so the directives are
/// not valid in them.
const EXEC_UNIT_TYPES: [(&str, &str); 4] = [
    (".service", "Service"),
    (".socket", "Socket"),
    (".mount", "Mount"),
    (".swap", "Swap"),
];

/// The vendor system unit directory, searched first.
const VENDOR_UNIT_DIR: &str = "/usr/lib/systemd/system";

/// The admin system unit directory. A unit file here replaces the vendor
/// unit of the same filename whole (`systemd.unit(5)`, unit load path).
const ETC_UNIT_DIR: &str = "/etc/systemd/system";

/// The longest path component systemd accepts, in bytes (`NAME_MAX`).
const NAME_MAX: usize = 255;

/// The longest directory or symlink name systemd resolves, in bytes:
/// `unit_path_printf` refuses a longer one before simplifying it (252 and
/// 257, `src/core/unit-printf.h`, `PATH_MAX - 1`).
const UNIT_PATH_MAX: usize = 4095;

/// The directory name systemd reserves under each directive's root for
/// `DynamicUser=`; an entry naming it or a path below it is refused.
const RESERVED_DIRECTORY: &str = "private";

/// The one flag systemd 257 accepts in an entry's third part.
const READ_ONLY_FLAG: &str = "ro";

/// One unit file's directory directive entries, as in effect once the
/// file's own empty-assignment resets are applied.
struct UnitDirectories {
    path: String,
    name: String,
    in_etc: bool,
    entries: HashMap<&'static str, Vec<String>>,
}

impl UnitDirectories {
    /// Whether `directive` creates `relative` (the path below the
    /// directive's root): an entry names it exactly, or names a path below
    /// it, whose parents systemd creates too.
    fn declares(&self, directive: &str, relative: &str) -> bool {
        self.entries.get(directive).is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry == relative
                    || entry
                        .strip_prefix(relative)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
        })
    }
}

/// The directory directives of every system unit file, read once per
/// scan.
#[derive(Default)]
struct UnitDirectoryIndex {
    /// Vendor units then `/etc` units, each in filename order: the
    /// search order `declared_by` records.
    units: Vec<UnitDirectories>,
    /// Filenames in `/etc` that replace the vendor unit of the same name:
    /// regular unit files and masking symlinks.
    etc_names: HashSet<String>,
}

impl UnitDirectoryIndex {
    /// The unit files whose `directive` creates `relative`, in search
    /// order. A vendor unit counts only when no `/etc` unit of its name
    /// replaces it, or when that `/etc` unit declares the directory as
    /// well: the export needs both paths then, because excluding the
    /// `/etc` file brings the vendor one back into effect.
    fn declared_by(&self, directive: &str, relative: &str) -> Vec<String> {
        let matching: Vec<&UnitDirectories> = self
            .units
            .iter()
            .filter(|unit| unit.declares(directive, relative))
            .collect();
        matching
            .iter()
            .filter(|unit| {
                unit.in_etc
                    || !self.etc_names.contains(&unit.name)
                    || matching.iter().any(|m| m.in_etc && m.name == unit.name)
            })
            .map(|unit| unit.path.clone())
            .collect()
    }
}

/// The section `name`'s unit type reads directory directives from, or
/// `None` when it is not an execution unit.
fn exec_section(name: &str) -> Option<&'static str> {
    EXEC_UNIT_TYPES
        .iter()
        .find(|(suffix, _)| name.ends_with(suffix))
        .map(|(_, section)| *section)
}

/// `path` as systemd's `path_simplify_and_warn` with `PATH_CHECK_RELATIVE`
/// leaves it (systemd 252 and 257): redundant slashes and `.` components
/// removed. `None` where systemd refuses it: empty, longer than
/// [`UNIT_PATH_MAX`] before simplifying, absolute, holding a `..`
/// component or a component longer than [`NAME_MAX`], or nothing left but
/// `.`.
fn simplified_relative_path(path: &str) -> Option<String> {
    if path.is_empty() || path.len() > UNIT_PATH_MAX || path.starts_with('/') {
        return None;
    }
    let components: Vec<&str> = path
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect();
    if components.is_empty()
        || components
            .iter()
            .any(|component| *component == ".." || component.len() > NAME_MAX)
    {
        return None;
    }
    Some(components.join("/"))
}

/// The directory one entry makes systemd create, or `None` when systemd
/// skips the entry: its directory or its symlink name is not a relative
/// normalized path, its directory is [`RESERVED_DIRECTORY`] or below it,
/// or it carries a flag other than [`READ_ONLY_FLAG`]. 252 ignores the
/// flags part that 257 refuses, so an entry either refuses is skipped.
fn created_directory(entry: ExecDirectoryEntry) -> Option<String> {
    let directory = simplified_relative_path(&entry.source)?;
    if directory.split('/').next() == Some(RESERVED_DIRECTORY) {
        return None;
    }
    if let Some(link) = entry.link.filter(|link| !link.is_empty()) {
        simplified_relative_path(&link)?;
    }
    if entry.flags.is_some_and(|flags| flags != READ_ONLY_FLAG) {
        return None;
    }
    Some(directory)
}

/// The directory directive entries of one unit file, read from `section`
/// only. Comments and continuations follow systemd's parser
/// ([`logical_lines`]), each value's entries its directive parser
/// ([`exec_directory_entries`], [`created_directory`]), and an empty
/// assignment clears the entries before it.
///
/// Unit specifiers (`%i`) are not expanded, so an entry holding one is
/// matched as written; template instances are not resolved.
fn parse_unit_directories(content: &str, section: &str) -> HashMap<&'static str, Vec<String>> {
    let mut entries: HashMap<&'static str, Vec<String>> = HashMap::new();
    let mut current: Option<String> = None;
    for line in logical_lines(content) {
        let line = line.trim_matches(UNIT_FILE_WHITESPACE);
        if line.starts_with('[') && line.ends_with(']') {
            current = Some(line[1..line.len() - 1].to_owned());
            continue;
        }
        if current.as_deref() != Some(section) {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim_matches(UNIT_FILE_WHITESPACE);
        let Some(directive) = DIRECTORY_DIRECTIVES
            .iter()
            .map(|(_, directive, _)| *directive)
            .find(|directive| *directive == key)
        else {
            continue;
        };
        let list = entries.entry(directive).or_default();
        let value = value.trim_matches(UNIT_FILE_WHITESPACE);
        if value.is_empty() {
            list.clear();
            continue;
        }
        list.extend(
            exec_directory_entries(value)
                .into_iter()
                .filter_map(created_directory),
        );
    }
    entries
}

/// Read one unit directory's execution units into `units`, in filename
/// order. Only a regular file is read: a FIFO would block the scan.
///
/// A symlink is never a declarer: an alias names a unit file read under
/// its own name, so counting the link would list that file twice. In
/// `/etc` a symlink still decides which file loads for its own name, so
/// it replaces the vendor unit of that name, and is recorded in
/// `etc_names`, unless it resolves to that vendor file itself. That covers
/// a mask (`/dev/null`) and an alias of another unit alike; one that
/// cannot be resolved replaces it too, which over-provisions rather than
/// trusting a declarer that may not load.
fn load_unit_dir(
    exec: &dyn Executor,
    dir: &str,
    in_etc: bool,
    units: &mut Vec<UnitDirectories>,
    etc_names: &mut HashSet<String>,
) {
    let Ok(mut names) = exec.read_dir(Path::new(dir)) else {
        return;
    };
    names.sort();
    for name in names {
        let Some(section) = exec_section(&name) else {
            continue;
        };
        let path = format!("{dir}/{name}");
        match exec.file_kind(Path::new(&path)) {
            Ok(FileKind::Regular) => {}
            Ok(FileKind::Symlink) => {
                if in_etc && !links_to_vendor_unit(exec, &path, &name) {
                    etc_names.insert(name);
                }
                continue;
            }
            Ok(FileKind::Directory | FileKind::Special) | Err(_) => continue,
        }
        let Ok(content) = exec.read_file(Path::new(&path)) else {
            continue;
        };
        if in_etc {
            etc_names.insert(name.clone());
        }
        units.push(UnitDirectories {
            entries: parse_unit_directories(&content, section),
            path,
            name,
            in_etc,
        });
    }
}

/// Whether the `/etc` symlink `path` resolves to the vendor unit file of
/// its own `name`, which then stays the file systemd loads.
fn links_to_vendor_unit(exec: &dyn Executor, path: &str, name: &str) -> bool {
    let vendor = format!("{VENDOR_UNIT_DIR}/{name}");
    match (
        exec.resolve_final_target(Path::new(path)),
        exec.resolve_final_target(Path::new(&vendor)),
    ) {
        (Ok(target), Ok(vendor)) => target == vendor,
        _ => false,
    }
}

/// Read every system unit file's directory directives.
///
/// What this does not see, each a known gap:
/// - drop-ins (`<unit>.d/*.conf`): a directive or a reset there;
/// - the `/run/systemd/system` and `/usr/local/lib/systemd/system` search
///   paths: a runtime mask or an administrator's replacement there;
/// - unit specifiers and template instances (`StateDirectory=foo/%i`);
/// - a parent's ownership and mode: a nested entry backs its parents
///   whatever the scan recorded for them, though systemd creates a
///   missing parent as root `0755`.
fn load_unit_directory_index(exec: &dyn Executor) -> UnitDirectoryIndex {
    let mut index = UnitDirectoryIndex::default();
    load_unit_dir(
        exec,
        VENDOR_UNIT_DIR,
        false,
        &mut index.units,
        &mut index.etc_names,
    );
    load_unit_dir(
        exec,
        ETC_UNIT_DIR,
        true,
        &mut index.units,
        &mut index.etc_names,
    );
    index
}

/// A tmpfiles.d entry whose type creates a directory: the fragment that
/// declares it and the line as written.
struct TmpfilesDirEntry {
    conf: String,
    line: String,
}

/// Directory-creating tmpfiles.d entries, keyed by the exact path each
/// one creates.
type TmpfilesIndex = HashMap<String, TmpfilesDirEntry>;

/// Read every tmpfiles.d fragment and index the entries that create a
/// directory.
///
/// Fragments are read in systemd precedence order and the first entry
/// claiming a path wins, both across fragments and within one.
///
/// Only a fragment that resolves to a regular file is read: a FIFO would
/// block the scan. The kind is read through symlinks, because a fragment
/// linked to a regular file is one systemd reads. Every `.conf` name still
/// claims its basename, read or not, so a link to `/dev/null` keeps
/// masking the lower-precedence fragment of that name.
fn load_tmpfiles_index(exec: &dyn Executor) -> TmpfilesIndex {
    let mut index = TmpfilesIndex::new();
    let mut claimed_basenames = HashSet::new();

    for dir in TMPFILES_DIRS {
        let Ok(mut basenames) = exec.read_dir(Path::new(dir)) else {
            continue;
        };
        // read_dir order is unspecified; systemd reads fragments in
        // lexicographic order and the first entry for a path wins.
        basenames.sort();
        for basename in basenames {
            if !basename.ends_with(TMPFILES_SUFFIX) || !claimed_basenames.insert(basename.clone()) {
                continue;
            }
            let conf = format!("{dir}/{basename}");
            let conf_path = Path::new(&conf);
            if !exec.file_metadata(conf_path).is_ok_and(|m| m.is_regular()) {
                continue;
            }
            let Ok(content) = exec.read_file(conf_path) else {
                continue;
            };
            index_tmpfiles_fragment(&conf, &content, &mut index);
        }
    }

    index
}

/// The type character and path of one tmpfiles.d line, split on
/// whitespace alone, with no unquoting or unescaping; `None` for a blank
/// line, a comment, or a line with no path field.
///
/// Deliberately not
/// [`TmpfilesEntry::parse`](inspectah_core::types::storage::TmpfilesEntry::parse),
/// which reads quoted and escaped paths as systemd does. The index counts
/// a matched line as backing whether or not systemd can run it, and a
/// line whose owner the image lacks does not run. Matching decoded paths
/// would count a quoted line as backing and drop the fallback the export
/// provisions for its directory, so the index keeps matching exactly the
/// lines it always has until effective backing accounts for whether a
/// line can run.
fn raw_type_and_path(line: &str) -> Option<(char, &str)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut fields = line.split_whitespace();
    let entry_type = fields.next()?.chars().next()?;
    Some((entry_type, fields.next()?))
}

/// Index one fragment's directory-creating entries into `index`.
fn index_tmpfiles_fragment(conf: &str, content: &str, index: &mut TmpfilesIndex) {
    for raw in content.lines() {
        let Some((entry_type, path)) = raw_type_and_path(raw) else {
            continue;
        };
        let line = raw.trim();
        // A `%` specifier is expanded by systemd at runtime against state
        // this parser does not have, so such an entry matches no path.
        if path.contains('%') {
            continue;
        }
        if !DIRECTORY_CREATING_TYPES.contains(&entry_type) {
            continue;
        }
        index
            .entry(path.to_string())
            .or_insert_with(|| TmpfilesDirEntry {
                conf: conf.to_string(),
                line: line.to_string(),
            });
    }
}

/// Ask rpm which package owns `path`.
fn query_owning_package(exec: &dyn Executor, path: &str) -> Option<String> {
    let result = exec.run(
        "rpm",
        &[
            "--query",
            "--file",
            path,
            "--qf",
            OWNING_PACKAGE_QUERY_FORMAT,
        ],
    );
    if result.exit_code != 0 {
        return None;
    }
    result
        .stdout
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

/// Determine the backing mechanism for a /var directory.
///
/// Checks, in order: a tmpfiles.d entry that creates exactly this path,
/// systemd directory directives (StateDirectory, CacheDirectory,
/// LogsDirectory), RPM ownership. Falls back to `Unbacked` if no
/// backing is found.
///
/// A parent's `d` line backs the parent and nothing below it, so there is
/// no ancestor walk: a directory only an ancestor's entry names is
/// `Unbacked`.
fn detect_var_dir_backing(
    exec: &dyn Executor,
    path: &str,
    rpm_owned: &HashSet<String>,
    tmpfiles: &TmpfilesIndex,
    units: &UnitDirectoryIndex,
) -> VarDirBacking {
    if let Some(entry) = tmpfiles.get(path) {
        return VarDirBacking::Tmpfiles {
            conf: entry.conf.clone(),
            line: entry.line.clone(),
        };
    }

    // Check systemd directory directives using the relative path
    // under each directive's base prefix.
    for (prefix, directive, backing) in DIRECTORY_DIRECTIVES {
        if let Some(relative) = path.strip_prefix(prefix) {
            if relative.is_empty() {
                continue;
            }
            let declared_by = units.declared_by(directive, relative);
            if !declared_by.is_empty() {
                return backing(declared_by);
            }
        }
    }

    // Check RPM ownership. A path rpm owns but will not name the owner of
    // falls through to Unbacked rather than carrying an empty package:
    // over-provisioning is the safe direction here, and it is what a
    // failed rpm query already produced through an empty owned set.
    //
    // "Here" is load-bearing, because the fleet case inverts it. This is
    // one host's verdict, where losing the proof costs a `d` line that is
    // free if the directory already exists and necessary if it does not.
    // One image serves a whole fleet, so any host's carried fragment
    // creates the directory on every host: once the aggregate merges, a
    // lost proof means a duplicate `d` line with order-dependent mode
    // resolution, and preferring the backed verdict is the safe
    // direction. See the var_directories dedup in `aggregate::merge`.
    if rpm_owned.contains(path)
        && let Some(package) = query_owning_package(exec, path)
    {
        return VarDirBacking::RpmOwned { package };
    }

    VarDirBacking::Unbacked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::types::account_name::AccountName;

    fn grep_success(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code: 0,
        }
    }

    fn owning_package_key(path: &str) -> String {
        format!("rpm --query --file {path} --qf {OWNING_PACKAGE_QUERY_FORMAT}")
    }

    /// A tmpfiles.d tree in the shape § 3.4's worked example describes:
    /// systemd's own `var.conf`, a host fragment under `/etc`, a runtime
    /// fragment under `/run`, label-only and non-directory entries, a
    /// basename present in both `/etc` and `/usr/lib`, and a file in a
    /// fragment directory that is not a fragment.
    fn tmpfiles_host() -> MockExecutor {
        MockExecutor::new()
            .with_dir("/etc/tmpfiles.d", vec!["appone.conf", "masked.conf"])
            .with_dir("/run/tmpfiles.d", vec!["runtime.conf"])
            .with_dir(
                "/usr/lib/tmpfiles.d",
                vec![
                    "var.conf",
                    "systemd.conf",
                    "labels.conf",
                    "cleanup.conf",
                    "masked.conf",
                    "notes.txt",
                ],
            )
            .with_file(
                "/etc/tmpfiles.d/appone.conf",
                "# application state\n\nd /var/lib/appone/cache 0750 appone appone -\n",
            )
            .with_file(
                "/etc/tmpfiles.d/masked.conf",
                "d /var/lib/from-etc 0755 root root -\n",
            )
            .with_file(
                "/run/tmpfiles.d/runtime.conf",
                "d /var/lib/rt 0755 root root -\n",
            )
            .with_file(
                "/usr/lib/tmpfiles.d/var.conf",
                "d /var/lib 0755 root root -\n\
                 d /var/log 0755 root root -\n\
                 d /var/cache 0755 root root -\n\
                 d /var/log/journal/%m 2755 root systemd-journal -\n",
            )
            .with_file(
                "/usr/lib/tmpfiles.d/systemd.conf",
                "d /var/lib/systemd/coredump 0755 root root 3d\n",
            )
            .with_file(
                "/usr/lib/tmpfiles.d/labels.conf",
                "z /var/lib/zonly 0755 root root -\n\
                 Z /var/lib/zrec - - - -\n\
                 e /var/lib/eonly - - - 30d\n\
                 f /var/lib/afile 0644 root root -\n",
            )
            .with_file(
                "/usr/lib/tmpfiles.d/cleanup.conf",
                "D /run/myapp 0755 root root -\n",
            )
            .with_file(
                "/usr/lib/tmpfiles.d/masked.conf",
                "d /var/lib/from-usr 0755 root root -\n",
            )
            .with_file(
                "/usr/lib/tmpfiles.d/notes.txt",
                "d /var/lib/not-a-fragment 0755 root root -\n",
            )
    }

    #[test]
    fn only_an_exact_directory_creator_backs_a_directory() {
        let exec = tmpfiles_host();
        let index = load_tmpfiles_index(&exec);
        let rpm_owned = HashSet::new();
        let backing = |path: &str| {
            detect_var_dir_backing(
                &exec,
                path,
                &rpm_owned,
                &index,
                &UnitDirectoryIndex::default(),
            )
        };

        // --- backed: an entry whose type creates exactly this path ---
        assert_eq!(
            backing("/var/lib/appone/cache"),
            VarDirBacking::Tmpfiles {
                conf: "/etc/tmpfiles.d/appone.conf".into(),
                line: "d /var/lib/appone/cache 0750 appone appone -".into(),
            }
        );
        assert_eq!(
            backing("/var/lib/rt"),
            VarDirBacking::Tmpfiles {
                conf: "/run/tmpfiles.d/runtime.conf".into(),
                line: "d /var/lib/rt 0755 root root -".into(),
            },
            "a /run fragment backs its own path and is recorded as such"
        );
        assert_eq!(
            backing("/var/lib"),
            VarDirBacking::Tmpfiles {
                conf: "/usr/lib/tmpfiles.d/var.conf".into(),
                line: "d /var/lib 0755 root root -".into(),
            },
            "/usr/lib fragments are read"
        );
        assert_eq!(
            backing("/var/lib/systemd/coredump"),
            VarDirBacking::Tmpfiles {
                conf: "/usr/lib/tmpfiles.d/systemd.conf".into(),
                line: "d /var/lib/systemd/coredump 0755 root root 3d".into(),
            },
            "a /usr/lib fragment backs a directory the discovery walk reaches"
        );
        assert_eq!(
            backing("/var/lib/from-etc"),
            VarDirBacking::Tmpfiles {
                conf: "/etc/tmpfiles.d/masked.conf".into(),
                line: "d /var/lib/from-etc 0755 root root -".into(),
            },
            "the /etc copy of a masked basename is the one that is read"
        );

        // --- unbacked: everything else ---
        for path in [
            // Nothing names it. The ancestor walk called this Tmpfiles
            // because systemd's `d /var/lib` contains the string.
            "/var/lib/pgsql",
            // A parent's `d` line creates the parent and nothing below it.
            "/var/lib/appone/cache/sub",
            // z, Z, e adjust a path that already exists; f creates a file.
            "/var/lib/zonly",
            "/var/lib/zrec",
            "/var/lib/eonly",
            "/var/lib/afile",
            // No entry anywhere names it.
            "/var/lib/foo",
            // Its basename is claimed by the /etc copy of masked.conf.
            "/var/lib/from-usr",
            // A % specifier matches neither itself nor any expansion.
            "/var/log/journal/%m",
            "/var/log/journal/3f2a1c",
            // cleanup.conf's D line creates /run/myapp, not this.
            "/var/myapp",
            // notes.txt is not a fragment, so its `d` line is not read.
            "/var/lib/not-a-fragment",
        ] {
            assert_eq!(
                backing(path),
                VarDirBacking::Unbacked,
                "{path} should have no tmpfiles backing"
            );
        }
    }

    /// Only `d`, `D`, `v`, `q`, `Q` create a directory at their own path.
    /// Modifiers after the type character do not change the kind.
    #[test]
    fn entry_type_decides_whether_a_line_backs_its_path() {
        let cases = [
            ("d", true),
            ("D", true),
            ("v", true),
            ("q", true),
            ("Q", true),
            ("d+", true),
            ("d!", true),
            ("d-", true),
            ("v=", true),
            ("q~", true),
            ("Q^", true),
            ("f", false),
            ("F", false),
            ("w", false),
            ("p", false),
            ("c", false),
            ("b", false),
            ("L", false),
            ("C", false),
            ("z", false),
            ("Z", false),
            ("e", false),
            ("a", false),
            ("A", false),
            ("h", false),
            ("H", false),
            ("t", false),
            ("T", false),
            ("r", false),
            ("R", false),
            ("x", false),
            ("X", false),
        ];
        let path = "/var/lib/typed";
        for (type_token, creates_directory) in cases {
            let mut index = TmpfilesIndex::new();
            index_tmpfiles_fragment(
                "/etc/tmpfiles.d/types.conf",
                &format!("{type_token} {path} 0755 root root -\n"),
                &mut index,
            );
            assert_eq!(
                index.contains_key(path),
                creates_directory,
                "type token {type_token:?}"
            );
        }
    }

    /// The index matches the raw, whitespace-split path, so a quoted or
    /// escaped path backs nothing, as before quoted fields were decoded.
    #[test]
    fn a_quoted_or_escaped_path_backs_nothing() {
        let mut index = TmpfilesIndex::new();
        index_tmpfiles_fragment(
            "/etc/tmpfiles.d/quoted.conf",
            "d \"/var/lib/quoted\" 0750 appuser appgroup -\n\
             d '/var/lib/single' 0750 appuser appgroup -\n\
             d /var/lib/x\\x2dy 0750 appuser appgroup -\n",
            &mut index,
        );
        for path in ["/var/lib/quoted", "/var/lib/single", "/var/lib/x-y"] {
            assert!(!index.contains_key(path), "{path}");
        }
    }

    #[test]
    fn first_entry_for_a_path_wins() {
        let mut index = TmpfilesIndex::new();
        index_tmpfiles_fragment(
            "/etc/tmpfiles.d/dup.conf",
            "d /var/lib/dup 0700 appone appone -\nd /var/lib/dup 0755 root root -\n",
            &mut index,
        );
        assert_eq!(
            index.get("/var/lib/dup").map(|e| e.line.as_str()),
            Some("d /var/lib/dup 0700 appone appone -")
        );
    }

    /// A host holding `files` (path, content) under the two unit
    /// directories, plus `links` (path, target), each listed in its
    /// directory.
    fn unit_host(files: &[(&str, &str)], links: &[(&str, &str)]) -> MockExecutor {
        let mut exec = MockExecutor::new()
            .with_dir(VENDOR_UNIT_DIR, Vec::new())
            .with_dir(ETC_UNIT_DIR, Vec::new());
        for (path, content) in files {
            let (dir, name) = path.rsplit_once('/').expect("absolute fixture path");
            exec = exec.with_dir_entry(dir, name).with_file(path, content);
        }
        for (path, target) in links {
            let (dir, name) = path.rsplit_once('/').expect("absolute fixture path");
            exec = exec.with_dir_entry(dir, name).with_link(path, target);
        }
        exec
    }

    #[test]
    fn a_unit_directive_backs_only_the_directories_systemd_creates() {
        const VENDOR: &str = "/usr/lib/systemd/system/myapp.service";
        const ETC: &str = "/etc/systemd/system/myapp.service";
        let state = |paths: &[&str]| VarDirBacking::StateDirectory {
            declared_by: paths.iter().map(|p| p.to_string()).collect(),
        };
        // (case, files, links, directory, expected); files and links are
        // (path, content) and (path, target).
        type Case = (
            &'static str,
            Vec<(&'static str, &'static str)>,
            Vec<(&'static str, &'static str)>,
            &'static str,
            VarDirBacking,
        );
        // Decoded, 4097 bytes; simplified, only `myapp`. The table holds
        // static text, so the built value is leaked for the test's life.
        let too_long_entry: &'static str =
            format!("[Service]\nStateDirectory={}myapp\n", "./".repeat(2046)).leak();
        let cases: Vec<Case> = vec![
            (
                "an exact entry backs",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp\n")],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "leading whitespace and spaces around = are a directive",
                vec![(VENDOR, "[Service]\n  StateDirectory = myapp\n")],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "a # comment declares nothing",
                vec![(VENDOR, "[Service]\n# StateDirectory=myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "a ; comment declares nothing",
                vec![(VENDOR, "[Service]\n;StateDirectory=myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "a longer name under the same prefix is another directory",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp-extra\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "one entry of a whitespace-separated list backs",
                vec![(VENDOR, "[Service]\nStateDirectory=other  myapp\n")],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "the part before a symlink name is the directory",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp:alias\n")],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "a symlink name is not a directory",
                vec![(VENDOR, "[Service]\nStateDirectory=other:myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry below the directory creates it as a parent",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp/sub\n")],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "the relative path below the root is matched, not the leaf",
                vec![(
                    "/usr/lib/systemd/system/postgresql.service",
                    "[Service]\nStateDirectory=postgresql/data\n",
                )],
                vec![],
                "/var/lib/postgresql/data",
                state(&["/usr/lib/systemd/system/postgresql.service"]),
            ),
            (
                "a bare leaf entry is a different directory",
                vec![(
                    "/usr/lib/systemd/system/other.service",
                    "[Service]\nStateDirectory=data\n",
                )],
                vec![],
                "/var/lib/postgresql/data",
                VarDirBacking::Unbacked,
            ),
            (
                "an empty assignment clears the entries before it",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp\nStateDirectory=\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "a directive outside the unit type's section is ignored",
                vec![(VENDOR, "[Unit]\nStateDirectory=myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "a unit type with no execution context is not read",
                vec![(
                    "/usr/lib/systemd/system/myapp.timer",
                    "[Service]\nStateDirectory=myapp\n",
                )],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an /etc unit with no directive replaces the vendor unit",
                vec![
                    (VENDOR, "[Service]\nStateDirectory=myapp\n"),
                    (ETC, "[Service]\nExecStart=/usr/bin/myapp\n"),
                ],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an /etc unit that declares it keeps the vendor declarer too",
                vec![
                    (VENDOR, "[Service]\nStateDirectory=myapp\n"),
                    (ETC, "[Service]\nStateDirectory=myapp\n"),
                ],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR, ETC]),
            ),
            (
                "an /etc unit of another name leaves the vendor unit in effect",
                vec![
                    (VENDOR, "[Service]\nStateDirectory=myapp\n"),
                    ("/etc/systemd/system/other.service", "[Service]\n"),
                ],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "a masked unit declares nothing",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp\n")],
                vec![(ETC, "/dev/null")],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "a vendor alias symlink is not a second declarer",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp\n")],
                vec![("/usr/lib/systemd/system/alias.service", VENDOR)],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "an /etc alias symlink is not a second declarer",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp\n")],
                vec![("/etc/systemd/system/alias.service", VENDOR)],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "an /etc link to the vendor file of its name leaves it in effect",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp\n")],
                vec![(ETC, VENDOR)],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "an /etc alias of another unit replaces the vendor unit of its name",
                vec![
                    (VENDOR, "[Service]\nStateDirectory=myapp\n"),
                    (
                        "/usr/lib/systemd/system/replacement.service",
                        "[Service]\nExecStart=/usr/bin/replacement\n",
                    ),
                ],
                vec![(ETC, "/usr/lib/systemd/system/replacement.service")],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "a quoted entry is one directory",
                vec![(VENDOR, "[Service]\nStateDirectory=\"alpha myapp beta\"\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "a quoted entry backs the directory it names whole",
                vec![(VENDOR, "[Service]\nStateDirectory=\"alpha myapp beta\"\n")],
                vec![],
                "/var/lib/alpha myapp beta",
                state(&[VENDOR]),
            ),
            (
                "an escaped space does not separate entries",
                vec![(VENDOR, "[Service]\nStateDirectory=alpha\\x20myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an escape is read before matching",
                vec![(VENDOR, "[Service]\nStateDirectory=my\\x61pp\n")],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "the entries before one systemd cannot read are kept",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp \"other\n")],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "quotes inside a quoted entry are part of its name",
                vec![(VENDOR, "[Service]\nStateDirectory=\"'myapp'\"\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry of : alone ends the value, as in systemd 252",
                vec![(VENDOR, "[Service]\nStateDirectory=earlier : myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an invalid \\U code point ends the value",
                vec![(VENDOR, "[Service]\nStateDirectory=\\U0000FFFF myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry longer than a unit path is refused before simplifying",
                vec![(VENDOR, too_long_entry)],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an absolute entry is refused",
                vec![(VENDOR, "[Service]\nStateDirectory=/myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry with a .. component is refused",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp/../other\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry of . alone is refused",
                vec![(VENDOR, "[Service]\nStateDirectory=.\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry under private is refused",
                vec![(VENDOR, "[Service]\nStateDirectory=private/myapp\n")],
                vec![],
                "/var/lib/private",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry with an empty directory part is refused",
                vec![(VENDOR, "[Service]\nStateDirectory=:myapp\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry with an absolute symlink name is refused",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp:/alias\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry with an unknown flag is refused",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp::bogus\n")],
                vec![],
                "/var/lib/myapp",
                VarDirBacking::Unbacked,
            ),
            (
                "an entry with the ro flag backs",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp::ro\n")],
                vec![],
                "/var/lib/myapp",
                state(&[VENDOR]),
            ),
            (
                "redundant slashes and . components are simplified away",
                vec![(VENDOR, "[Service]\nStateDirectory=myapp/./data//\n")],
                vec![],
                "/var/lib/myapp/data",
                state(&[VENDOR]),
            ),
            (
                "CacheDirectory backs under /var/cache",
                vec![(
                    "/usr/lib/systemd/system/httpd.service",
                    "[Service]\nCacheDirectory=httpd\n",
                )],
                vec![],
                "/var/cache/httpd",
                VarDirBacking::CacheDirectory {
                    declared_by: vec!["/usr/lib/systemd/system/httpd.service".into()],
                },
            ),
            (
                "LogsDirectory backs under /var/log, from a socket unit",
                vec![(
                    "/usr/lib/systemd/system/nginx.socket",
                    "[Socket]\nLogsDirectory=nginx\n",
                )],
                vec![],
                "/var/log/nginx",
                VarDirBacking::LogsDirectory {
                    declared_by: vec!["/usr/lib/systemd/system/nginx.socket".into()],
                },
            ),
        ];

        for (case, files, links, path, expected) in cases {
            let exec = unit_host(&files, &links);
            let units = load_unit_directory_index(&exec);
            assert_eq!(
                detect_var_dir_backing(&exec, path, &HashSet::new(), &TmpfilesIndex::new(), &units),
                expected,
                "{case}"
            );
        }
    }

    /// A FIFO is never opened: with no writer, reading one blocks the
    /// scan. The mock panics if `read_file` opens it.
    #[test]
    fn a_special_file_in_a_unit_directory_is_not_read() {
        const FIFO: &str = "/etc/systemd/system/probe.service";
        let exec = unit_host(
            &[(
                "/usr/lib/systemd/system/myapp.service",
                "[Service]\nStateDirectory=myapp\n",
            )],
            &[],
        )
        .with_dir_entry(ETC_UNIT_DIR, "probe.service")
        .with_special_file(FIFO);
        let units = load_unit_directory_index(&exec);
        assert_eq!(
            units.declared_by("StateDirectory", "myapp"),
            vec!["/usr/lib/systemd/system/myapp.service".to_string()]
        );
    }

    /// Only a fragment that resolves to a regular file is read. A FIFO,
    /// which the mock stats as one and panics on if `read_file` opens it,
    /// would block the scan on a real host. A link to a regular file is a
    /// fragment systemd reads, and a link to `/dev/null` still masks the
    /// vendor fragment of its name.
    #[test]
    fn only_fragments_resolving_to_regular_files_are_read() {
        let exec = MockExecutor::new()
            .with_dir(
                "/etc/tmpfiles.d",
                vec!["probe.conf", "myapp.conf", "linked.conf", "masked.conf"],
            )
            .with_dir("/usr/lib/tmpfiles.d", vec!["masked.conf"])
            .with_special_file("/etc/tmpfiles.d/probe.conf")
            .with_file(
                "/etc/tmpfiles.d/myapp.conf",
                "d /var/lib/myapp 0755 root root -\n",
            )
            .with_link(
                "/etc/tmpfiles.d/linked.conf",
                "/usr/share/linked/tmpfiles.conf",
            )
            .with_file(
                "/usr/share/linked/tmpfiles.conf",
                "d /var/lib/linked 0755 root root -\n",
            )
            .with_link("/etc/tmpfiles.d/masked.conf", "/dev/null")
            .with_special_file("/dev/null")
            .with_file(
                "/usr/lib/tmpfiles.d/masked.conf",
                "d /var/lib/masked 0755 root root -\n",
            );
        let index = load_tmpfiles_index(&exec);
        let mut paths: Vec<&String> = index.keys().collect();
        paths.sort();
        assert_eq!(paths, vec!["/var/lib/linked", "/var/lib/myapp"]);
    }

    #[test]
    fn rpm_owned_records_the_owning_package() {
        let exec = MockExecutor::new()
            .with_command(&owning_package_key("/var/lib/rpm"), grep_success("rpm\n"));
        let rpm_owned = HashSet::from(["/var/lib/rpm".to_string()]);
        let result = detect_var_dir_backing(
            &exec,
            "/var/lib/rpm",
            &rpm_owned,
            &TmpfilesIndex::new(),
            &UnitDirectoryIndex::default(),
        );
        assert_eq!(
            result,
            VarDirBacking::RpmOwned {
                package: "rpm".into()
            }
        );
    }

    /// A directory can be claimed by more than one mechanism at once —
    /// a `d` line and a `StateDirectory=` for the same path is ordinary.
    /// The order the three checks run in picks which payload the
    /// snapshot carries, and Task 19 branches on that payload, so the
    /// order is part of the contract rather than an implementation
    /// detail. Each case leaves the earlier mechanisms live, so the
    /// assertion fails if any of the three moves.
    #[test]
    fn a_tmpfiles_entry_outranks_both_a_directive_and_rpm_ownership() {
        let path = "/var/lib/myapp";
        let exec = unit_host(
            &[(
                "/usr/lib/systemd/system/myapp.service",
                "[Service]\nStateDirectory=myapp\n",
            )],
            &[],
        )
        .with_command(&owning_package_key(path), grep_success("myapp\n"));
        let units = load_unit_directory_index(&exec);
        let rpm_owned = HashSet::from([path.to_string()]);
        let mut tmpfiles = TmpfilesIndex::new();
        index_tmpfiles_fragment(
            "/etc/tmpfiles.d/myapp.conf",
            "d /var/lib/myapp 0750 myapp myapp -\n",
            &mut tmpfiles,
        );

        assert_eq!(
            detect_var_dir_backing(&exec, path, &rpm_owned, &tmpfiles, &units),
            VarDirBacking::Tmpfiles {
                conf: "/etc/tmpfiles.d/myapp.conf".into(),
                line: "d /var/lib/myapp 0750 myapp myapp -".into(),
            }
        );
    }

    #[test]
    fn a_directive_outranks_rpm_ownership() {
        let path = "/var/lib/myapp";
        let exec = unit_host(
            &[(
                "/usr/lib/systemd/system/myapp.service",
                "[Service]\nStateDirectory=myapp\n",
            )],
            &[],
        )
        .with_command(&owning_package_key(path), grep_success("myapp\n"));
        let units = load_unit_directory_index(&exec);
        let rpm_owned = HashSet::from([path.to_string()]);

        // Empty by construction, so the tmpfiles branch misses for a
        // reason a reader can see rather than by a fixture that happens
        // not to name this path.
        assert_eq!(
            detect_var_dir_backing(&exec, path, &rpm_owned, &TmpfilesIndex::new(), &units),
            VarDirBacking::StateDirectory {
                declared_by: vec!["/usr/lib/systemd/system/myapp.service".into()]
            }
        );
    }

    #[test]
    fn rpm_owned_without_a_named_owner_is_unbacked() {
        // The negative half: in the owned set, but rpm will not name the
        // owner. An RpmOwned payload with no package is not a verdict.
        let exec = MockExecutor::new();
        let rpm_owned = HashSet::from(["/var/lib/rpm".to_string()]);
        let result = detect_var_dir_backing(
            &exec,
            "/var/lib/rpm",
            &rpm_owned,
            &TmpfilesIndex::new(),
            &UnitDirectoryIndex::default(),
        );
        assert_eq!(result, VarDirBacking::Unbacked);
    }

    #[test]
    fn unbacked_fallback() {
        let exec = MockExecutor::new();
        let result = detect_var_dir_backing(
            &exec,
            "/var/lib/custom-app/data",
            &HashSet::new(),
            &TmpfilesIndex::new(),
            &UnitDirectoryIndex::default(),
        );
        assert_eq!(result, VarDirBacking::Unbacked);
    }

    #[test]
    fn discover_var_dirs_depth2_with_dedup() {
        // find under /var/lib returns both depth-1 and depth-2 entries;
        // the parent should be deduplicated away when a child exists.
        let exec = MockExecutor::new()
            .with_command(
                "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: "/var/lib/pgsql\n/var/lib/pgsql/data\n/var/lib/rpm\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            )
            .with_command(
                "stat -c %04a %u %g %U %G /var/lib/pgsql",
                grep_success("0755 0 0 root root\n"),
            )
            .with_command(
                "find /var/log -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: "/var/log/myapp\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            )
            .with_command(
                "find /var/cache -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            );

        let (dirs, _warnings) = discover_var_directories(&exec);
        let paths: Vec<&str> = dirs.iter().map(|d| d.path.as_str()).collect();

        assert!(
            !paths.contains(&"/var/lib/pgsql"),
            "a 0755 root:root parent should be deduplicated when child exists"
        );
        assert!(
            paths.contains(&"/var/lib/pgsql/data"),
            "depth-2 leaf should be kept"
        );
        assert!(
            paths.contains(&"/var/lib/rpm"),
            "depth-1 leaf with no children should be kept"
        );
        assert!(
            paths.contains(&"/var/log/myapp"),
            "depth-1 entry from another base should be kept"
        );
    }

    #[test]
    fn discover_var_directories_captures_ownership_root() {
        let exec = MockExecutor::new()
            .with_command(
                "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: "/var/lib/rpm\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            )
            .with_command(
                "find /var/log -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            )
            .with_command(
                "find /var/cache -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            )
            .with_command(
                "stat -c %04a %u %g %U %G /var/lib/rpm",
                ExecResult {
                    stdout: "0755 0 0 root root\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            );

        let (dirs, warnings) = discover_var_directories(&exec);
        assert!(warnings.is_empty());
        assert_eq!(dirs.len(), 1);
        let dir = &dirs[0];
        assert_eq!(dir.path, "/var/lib/rpm");
        assert_eq!(
            dir.ownership,
            var_recorded(var_named("root", 0), var_named("root", 0), 0o755)
        );
    }

    #[test]
    fn discover_var_directories_captures_ownership_service_account() {
        let exec = MockExecutor::new()
            .with_command(
                "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: "/var/lib/pgsql/data\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            )
            .with_command(
                "find /var/log -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            )
            .with_command(
                "find /var/cache -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            )
            .with_command(
                "stat -c %04a %u %g %U %G /var/lib/pgsql/data",
                ExecResult {
                    stdout: "0750 26 26 postgres postgres\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            );

        let (dirs, warnings) = discover_var_directories(&exec);
        assert!(warnings.is_empty());
        assert_eq!(dirs.len(), 1);
        let dir = &dirs[0];
        assert_eq!(dir.path, "/var/lib/pgsql/data");
        assert_eq!(
            dir.ownership,
            var_recorded(var_named("postgres", 26), var_named("postgres", 26), 0o750)
        );
    }

    /// A `find` and `stat` host for the `/var` tests: `lib`, `log` and
    /// `cache` are each base's `find` output, and `stats` maps a path to
    /// its `stat` answer. A path with no entry fails `stat`.
    fn var_host(lib: &str, log: &str, cache: &str, stats: &[(&str, ExecResult)]) -> MockExecutor {
        let mut exec = MockExecutor::new();
        for (base, out) in [("/var/lib", lib), ("/var/log", log), ("/var/cache", cache)] {
            exec = exec.with_command(
                &format!("find {base} -mindepth 1 -maxdepth 2 -type d ! -empty"),
                grep_success(out),
            );
        }
        for (path, result) in stats {
            exec = exec.with_command(&format!("stat -c %04a %u %g %U %G {path}"), result.clone());
        }
        exec
    }

    fn var_ownership<'a>(dirs: &'a [VarDirectory], path: &str) -> &'a Ownership {
        &dirs
            .iter()
            .find(|d| d.path == path)
            .unwrap_or_else(|| panic!("{path} is kept: {dirs:?}"))
            .ownership
    }

    fn var_recorded(owner: AccountRef, group: AccountRef, mode: u16) -> Ownership {
        Ownership::Recorded {
            owner,
            group,
            mode: Mode::new(mode).expect("valid mode"),
        }
    }

    fn var_named(name: &str, id: u32) -> AccountRef {
        AccountRef::Named {
            name: AccountName::parse(name).expect("valid name"),
            id,
        }
    }

    /// T10 (scan half): a parent whose ownership departs from
    /// `0755 root:root` is kept beside its leaf; a `0755 root:root`
    /// parent is dropped as before; `UNKNOWN` names and a name the
    /// export may not write map to `Unnamed`; a failed `stat` maps to
    /// `Unknown` and keeps its parent too.
    #[test]
    fn t10_parent_kept() {
        let exec = var_host(
            "/var/lib/pgsql\n/var/lib/pgsql/data\n/var/lib/rpm\n/var/lib/rpm/sub\n\
             /var/lib/web\n/var/lib/web/html\n/var/lib/machine\n",
            "/var/log/orphan\n",
            "/var/cache/unread\n/var/cache/unread/sub\n",
            &[
                (
                    "/var/lib/pgsql",
                    grep_success("0700 26 26 postgres postgres\n"),
                ),
                (
                    "/var/lib/pgsql/data",
                    grep_success("0700 26 26 postgres postgres\n"),
                ),
                ("/var/lib/rpm", grep_success("0755 0 0 root root\n")),
                ("/var/lib/rpm/sub", grep_success("0755 0 0 root root\n")),
                ("/var/lib/web", grep_success("0755 0 48 root apache\n")),
                (
                    "/var/lib/web/html",
                    grep_success("0755 48 48 apache apache\n"),
                ),
                (
                    "/var/lib/machine",
                    grep_success("0750 4400 4400 machine$ machine$\n"),
                ),
                (
                    "/var/log/orphan",
                    grep_success("0750 4321 4322 UNKNOWN UNKNOWN\n"),
                ),
                (
                    "/var/cache/unread/sub",
                    grep_success("0755 0 0 root root\n"),
                ),
            ],
        );

        let (dirs, warnings) = discover_var_directories(&exec);

        let paths: Vec<&str> = dirs.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "/var/lib/pgsql",
                "/var/lib/pgsql/data",
                "/var/lib/rpm/sub",
                "/var/lib/web",
                "/var/lib/web/html",
                "/var/lib/machine",
                "/var/log/orphan",
                "/var/cache/unread",
                "/var/cache/unread/sub",
            ],
            "only the 0755 root:root parent /var/lib/rpm is dropped"
        );
        let postgres = var_recorded(var_named("postgres", 26), var_named("postgres", 26), 0o700);
        assert_eq!(var_ownership(&dirs, "/var/lib/pgsql"), &postgres);
        assert_eq!(var_ownership(&dirs, "/var/lib/pgsql/data"), &postgres);
        assert_eq!(
            var_ownership(&dirs, "/var/lib/web"),
            &var_recorded(var_named("root", 0), var_named("apache", 48), 0o755),
            "a root-owned parent whose group is not root departs"
        );
        assert_eq!(
            var_ownership(&dirs, "/var/lib/machine"),
            &var_recorded(
                AccountRef::Unnamed {
                    id: 4400,
                    host_name: Some("machine$".into())
                },
                AccountRef::Unnamed {
                    id: 4400,
                    host_name: Some("machine$".into())
                },
                0o750
            ),
            "a name the export may not write keeps its host name for the notice"
        );
        assert_eq!(
            var_ownership(&dirs, "/var/log/orphan"),
            &var_recorded(
                AccountRef::Unnamed {
                    id: 4321,
                    host_name: None
                },
                AccountRef::Unnamed {
                    id: 4322,
                    host_name: None
                },
                0o750
            ),
            "stat's UNKNOWN is an id with no name"
        );
        assert!(
            matches!(
                var_ownership(&dirs, "/var/cache/unread"),
                Ownership::Unknown { reason } if !reason.is_empty()
            ),
            "a failed stat is Unknown: {:?}",
            var_ownership(&dirs, "/var/cache/unread")
        );
        assert_eq!(warnings.len(), 1, "one warning, for the unread parent");
        assert!(warnings[0].message.contains("/var/cache/unread"));
    }

    /// A `stat` line whose id does not parse is a failed read, `Unknown`,
    /// not a root-owned directory: the export falls back as for any
    /// unread directory rather than writing a `d` line from a guess.
    #[test]
    fn a_stat_line_with_an_unparsable_id_is_unknown() {
        for line in ["0755 abc 0 root root\n", "0755 0 -1 root root\n"] {
            let exec = var_host(
                "/var/lib/odd\n",
                "",
                "",
                &[("/var/lib/odd", grep_success(line))],
            );
            let (dirs, _) = discover_var_directories(&exec);
            assert!(
                matches!(
                    var_ownership(&dirs, "/var/lib/odd"),
                    Ownership::Unknown { .. }
                ),
                "{line:?}: {:?}",
                var_ownership(&dirs, "/var/lib/odd")
            );
        }
    }

    #[test]
    fn discover_var_directories_captures_non_default_mode() {
        let exec = MockExecutor::new()
            .with_command(
                "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: "/var/lib/shared\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            )
            .with_command(
                "find /var/log -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            )
            .with_command(
                "find /var/cache -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            )
            .with_command(
                "stat -c %04a %u %g %U %G /var/lib/shared",
                ExecResult {
                    stdout: "2770 1000 100 webadmin webgroup\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            );

        let (dirs, warnings) = discover_var_directories(&exec);
        assert!(warnings.is_empty());
        assert_eq!(dirs.len(), 1);
        let dir = &dirs[0];
        assert_eq!(dir.path, "/var/lib/shared");
        assert_eq!(
            dir.ownership,
            var_recorded(
                var_named("webadmin", 1000),
                var_named("webgroup", 100),
                0o2770
            )
        );
    }

    #[test]
    fn discover_var_directories_stat_failure_degradation() {
        let exec = MockExecutor::new()
            .with_command(
                "find /var/lib -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: "/var/lib/missing\n".to_string(),
                    stderr: String::new(),
                    exit_code: 0,
                },
            )
            .with_command(
                "find /var/log -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            )
            .with_command(
                "find /var/cache -mindepth 1 -maxdepth 2 -type d ! -empty",
                ExecResult {
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_code: 1,
                },
            )
            .with_command(
                "stat -c %04a %u %g %U %G /var/lib/missing",
                ExecResult {
                    stdout: String::new(),
                    stderr: "stat: cannot stat '/var/lib/missing': No such file or directory\n"
                        .to_string(),
                    exit_code: 1,
                },
            );

        let (dirs, warnings) = discover_var_directories(&exec);
        assert_eq!(warnings.len(), 1, "stat failure should emit a warning");
        assert!(warnings[0].message.contains("/var/lib/missing"));
        assert_eq!(
            warnings[0].message,
            "Could not read ownership/mode for /var/lib/missing: the export writes a \
             create-only tmpfiles.d line, so a new install makes it 0700 root:root and \
             an existing directory keeps its owner and mode"
        );
        assert_eq!(dirs.len(), 1);
        let dir = &dirs[0];
        assert_eq!(dir.path, "/var/lib/missing");
        assert!(
            matches!(&dir.ownership, Ownership::Unknown { reason } if reason == "stat exited 1: not found"),
            "the failed stat's reason is its class, not its stderr: {:?}",
            dir.ownership
        );
    }
}
