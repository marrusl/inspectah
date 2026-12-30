use inspectah_core::machine_state::{Screened, ScreenedExecutor};
use inspectah_core::ownership_recorder::OwnershipRecorder;
use inspectah_core::traits::executor::{Executor, FileMagic, FinalLink};
use inspectah_core::traits::inspector::{
    InspectionContext, Inspector, InspectorError, InspectorOutput, RpmState,
};
use inspectah_core::traits::progress::ProgressSink;
use inspectah_core::types::Disposition;
use inspectah_core::types::completeness::{InspectorId, SectionData, SourceSystemKind};
use inspectah_core::types::config::{ConfigCategory, ConfigFileEntry, ConfigFileKind};
use inspectah_core::types::machine_state::WithheldUnmanagedEntry;
use inspectah_core::types::nonrpm::{
    FileType, LanguagePackage, NonRpmItem, NonRpmSoftwareSection, PipPackage, ProvenanceSignals,
    UnmanagedFile, UnmanagedFileSection, UnmanagedUsrEntry,
};
use inspectah_core::types::progress::{ProbeId, ProbeOutcome, ProgressEvent};
use inspectah_core::types::redaction::{Confidence, RedactionHint};
use inspectah_core::types::system::SourceSystem;
use inspectah_core::types::warnings::Warning;
use inspectah_core::util::{
    METHOD_GEM_LOCKFILE, METHOD_GEM_SYSTEM, METHOD_NPM_GLOBAL, METHOD_NPM_LOCKFILE,
    METHOD_NPM_MANIFEST, METHOD_PIP_DIST_INFO, METHOD_PYTHON_VENV, env_hash,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// Directories to prune during recursive walks (build artifacts, caches).
///
/// NOTE: `"venv"` is intentionally absent. The venv walker specifically
/// looks FOR directories named `venv` (via `pyvenv.cfg`), so pruning
/// them defeats detection. `.venv` (dotfile convention) is kept because
/// it's more likely a development artifact than a deployed environment.
const PRUNE_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "__pycache__",
    ".tox",
    ".venv",
    ".cache",
    ".npm",
    "target",
    "build",
    "dist",
    ".eggs",
    "vendor",
];

/// .env file names to collect.
const ENV_FILE_NAMES: &[&str] = &[
    ".env",
    ".env.local",
    ".env.production",
    ".env.staging",
    ".env.development",
];

/// Secret-like environment variable name fragments that trigger redaction hints.
const SECRET_PATTERNS: &[&str] = &[
    "PASSWORD",
    "SECRET",
    "TOKEN",
    "KEY",
    "CREDENTIAL",
    "API_KEY",
    "ACCESS_KEY",
    "DATABASE_URL",
    "REDIS_URL",
];

/// The reason for a `.env` line that looks like a credential and assigns
/// no variable: the line can be the credential, so none of it is repeated.
const UNNAMED_ENV_LINE_REASON: &str =
    "a line in this .env file that sets no variable may contain a secret";

/// Why the ELF walk did not run on a host with `readelf`: the RPM file
/// list could not be read, and without it every RPM-installed program
/// under the scan roots would be reported as hand-installed.
const ELF_SCAN_SKIPPED_NO_OWNERSHIP_WARNING: &str = "The RPM file list could not be read, so the ELF binary scan was skipped. \
     Hand-installed (non-RPM) compiled programs under the scan roots were not \
     detected, because RPM-installed ones could not be told apart from them.";

/// Why the `/usr` unmanaged walk did not run: the RPM file list could not
/// be read, and without it every file under `/usr` would be reported as
/// unmanaged.
const USR_WALK_SKIPPED_NO_OWNERSHIP_WARNING: &str = "The RPM file list could not be read, so the /usr unmanaged file scan was skipped. \
     Files under /usr that no package installed were not detected, because \
     RPM-installed ones could not be told apart from them.";

/// Why the `/opt`, `/srv` and `/usr/local` unmanaged walk did not run: the
/// RPM file list could not be read, and without it every RPM-installed
/// file there would be reported as unmanaged and bundled.
const TIER2_WALK_SKIPPED_NO_OWNERSHIP_WARNING: &str = "The RPM file list could not be read, so the unmanaged file scan of /opt, /srv and /usr/local was skipped. \
     Files there that no package installed were not detected, because \
     RPM-installed ones could not be told apart from them.";

/// Why the system pip probe did not run: the RPM file list could not be
/// read, and without it every RPM-installed Python package would be
/// reported as installed with pip.
const PIP_SCAN_SKIPPED_NO_OWNERSHIP_WARNING: &str = "The RPM file list could not be read, so the system Python package scan was skipped. \
     Packages installed with pip into system site-packages were not detected, \
     because RPM-installed ones could not be told apart from them.";

/// Why the system gem probe did not run: the RPM file list could not be
/// read, and without it every RPM-installed gem would be reported as
/// installed with `gem`.
const GEM_SCAN_SKIPPED_NO_OWNERSHIP_WARNING: &str = "The RPM file list could not be read, so the system gem scan was skipped. \
     Gems installed with gem into the system gem directory were not detected, \
     because RPM-installed ones could not be told apart from them.";

/// The directory system pip packages are installed in, below each
/// interpreter's directory, and the suffix of each package's metadata
/// directory there: the entry the pip probe looks ownership up by.
const SITE_PACKAGES: &str = "site-packages";
const DIST_INFO_SUFFIX: &str = ".dist-info";

/// The directory below the gem directory holding each installed gem's
/// gemspec, and the gemspec's suffix: the entry the system gem probe
/// looks ownership up by.
const GEM_SPECIFICATIONS: &str = "specifications";
const GEMSPEC_SUFFIX: &str = ".gemspec";

/// How `gem list` marks the version of a gem that ships with Ruby itself:
/// `bundler (default: 2.4.19)`.
const GEM_DEFAULT_VERSION_PREFIX: &str = "default:";

/// Scan roots for non-RPM software.
const SCAN_ROOTS: &[&str] = &["/opt", "/srv", "/usr/local", "/var/www"];

/// Get the default scan roots as owned strings.
pub fn default_scan_roots() -> Vec<String> {
    SCAN_ROOTS.iter().map(|s| s.to_string()).collect()
}

/// Join a directory entry onto `dir` with exactly one separator.
///
/// Walks start at a scan root, and a root can be `/` (`--scan-path /`) or carry
/// a trailing slash, so a plain `format!("{dir}/{entry}")` yields `//home`.
fn child_path(dir: &str, entry: &str) -> String {
    format!("{}/{}", dir.trim_end_matches('/'), entry)
}

/// Ostree-internal /var paths to filter out.
const OSTREE_VAR_INTERNALS: &[&str] = &["var/lib/ostree", "var/lib/rpm-ostree", "var/lib/flatpak"];

/// Inspects non-RPM software: ELF binaries in /opt, /srv, /usr/local, /var/www,
/// Python venvs, pip/npm/gem packages, .env files, and git repos.
pub struct NonRpmInspector {
    effective_roots: Vec<String>,
}

impl NonRpmInspector {
    pub fn new() -> Self {
        Self {
            effective_roots: default_scan_roots(),
        }
    }

    /// Create an inspector with custom scan roots (default roots + CLI overrides).
    pub fn with_roots(roots: Vec<String>) -> Self {
        Self {
            effective_roots: roots,
        }
    }
}

impl Default for NonRpmInspector {
    fn default() -> Self {
        Self::new()
    }
}

impl Inspector for NonRpmInspector {
    fn id(&self) -> InspectorId {
        InspectorId::NonRpmSoftware
    }

    fn applicable_to(&self) -> &[SourceSystemKind] {
        &[SourceSystemKind::PackageBased]
    }

    fn inspect(
        &self,
        ctx: &InspectionContext<'_>,
        progress: &dyn ProgressSink,
    ) -> Result<InspectorOutput, InspectorError> {
        // Wave 2 ordering contract: require rpm_state presence.
        // None means RPM inspector failed entirely.
        // Some(_) means proceed. Ownership is not read from rpm_state: its
        // `owned_paths` holds only `/etc`, so it cannot say whether RPM owns
        // a file under `/opt` or `/usr/local`. The probes that need that read
        // the full RPM file list below instead.
        if ctx.rpm_state.is_none() {
            return Err(InspectorError::Failed {
                reason: "RPM state unavailable (non-RPM inspector requires RPM phase to complete)"
                    .to_string(),
            });
        }

        let exec = ctx.executor;
        let mut warnings = Vec::new();
        let mut redaction_hints = Vec::new();
        let mut section = NonRpmSoftwareSection {
            items: Vec::new(),
            env_files: Vec::new(),
        };

        let is_ostree = matches!(
            ctx.source_system,
            SourceSystem::RpmOstree { .. } | SourceSystem::Bootc { .. }
        );

        // Probe for readelf availability.
        let has_readelf = probe_command(exec, "readelf");
        let has_file = if has_readelf {
            probe_command(exec, "file")
        } else {
            false
        };

        if !has_readelf {
            warnings.push(Warning {
                inspector: "non_rpm_software".to_string(),
                message: "readelf was not found, so the ELF binary scan was skipped. \
                          Hand-installed (non-RPM) compiled programs under the scan roots \
                          were not detected."
                    .to_string(),
                ..Default::default()
            });
        }

        // One RPM file list for every probe that asks whether RPM owns a
        // path: the ELF walk, and the pip and gem probes. The ELF walk
        // reads file content, so it needs the list first: an RPM-owned
        // file is not non-RPM software, and is never opened (vendor agents
        // under `/opt` object to being read). Without the list each of
        // them is skipped, since a per-file `rpm -qf` fails the same way
        // for a path no package owns and for an rpmdb it cannot open.
        let rpm_owned = crate::rpm_ownership::try_build_rpm_owned_set(exec);
        if has_readelf && rpm_owned.is_none() {
            warnings.push(Warning {
                inspector: "non_rpm_software".to_string(),
                message: ELF_SCAN_SKIPPED_NO_OWNERSHIP_WARNING.to_string(),
                ..Default::default()
            });
        }

        // Scan directories for ELF binaries.
        progress.emit(ProgressEvent::ProbeStarted {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::ElfBinaries,
        });
        let pre = section.items.len();
        if let (true, Some(rpm_owned)) = (has_readelf, &rpm_owned) {
            scan_dirs(
                exec,
                &mut section,
                rpm_owned,
                has_file,
                &self.effective_roots,
            );
        }
        let found = section.items.len() - pre;
        progress.emit(ProgressEvent::ProbeFinished {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::ElfBinaries,
            outcome: if found > 0 {
                ProbeOutcome::Found { count: found }
            } else {
                ProbeOutcome::Empty
            },
        });

        // Scan Python venvs.
        progress.emit(ProgressEvent::ProbeStarted {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::PythonVenvs,
        });
        let pre = section.items.len();
        scan_python_venvs(
            exec,
            &mut section,
            &mut warnings,
            ctx.rpm_state,
            &self.effective_roots,
        );
        let found = section.items.len() - pre;
        progress.emit(ProgressEvent::ProbeFinished {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::PythonVenvs,
            outcome: if found > 0 {
                ProbeOutcome::Found { count: found }
            } else {
                ProbeOutcome::Empty
            },
        });

        // Scan pip packages (system-level dist-info).
        progress.emit(ProgressEvent::ProbeStarted {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::PipPackages,
        });
        let pre = section.items.len();
        scan_pip_packages(
            exec,
            &mut section,
            &mut warnings,
            is_ostree,
            rpm_owned.as_ref(),
        );
        let found = section.items.len() - pre;
        progress.emit(ProgressEvent::ProbeFinished {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::PipPackages,
            outcome: if found > 0 {
                ProbeOutcome::Found { count: found }
            } else {
                ProbeOutcome::Empty
            },
        });

        // Scan npm packages (package-lock.json).
        progress.emit(ProgressEvent::ProbeStarted {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::NpmPackages,
        });
        let pre = section.items.len();
        scan_npm_packages(exec, &mut section, is_ostree, &self.effective_roots);
        scan_npm_global_packages(exec, &mut section);
        let found = section.items.len() - pre;
        progress.emit(ProgressEvent::ProbeFinished {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::NpmPackages,
            outcome: if found > 0 {
                ProbeOutcome::Found { count: found }
            } else {
                ProbeOutcome::Empty
            },
        });

        // Scan gem packages (Gemfile.lock + system gems).
        progress.emit(ProgressEvent::ProbeStarted {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::GemPackages,
        });
        let pre = section.items.len();
        scan_gem_packages(exec, &mut section, is_ostree, &self.effective_roots);
        scan_system_gems(exec, &mut section, &mut warnings, rpm_owned.as_ref());
        let found = section.items.len() - pre;
        progress.emit(ProgressEvent::ProbeFinished {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::GemPackages,
            outcome: if found > 0 {
                ProbeOutcome::Found { count: found }
            } else {
                ProbeOutcome::Empty
            },
        });

        // Collect .env files.
        progress.emit(ProgressEvent::ProbeStarted {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::EnvFiles,
        });
        let pre = section.env_files.len();
        let mut degraded_reasons: Vec<String> = Vec::new();
        collect_env_files(
            exec,
            &mut section,
            &mut redaction_hints,
            &self.effective_roots,
            &mut degraded_reasons,
        );
        let found = section.env_files.len() - pre;
        progress.emit(ProgressEvent::ProbeFinished {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::EnvFiles,
            outcome: if found > 0 {
                ProbeOutcome::Found { count: found }
            } else {
                ProbeOutcome::Empty
            },
        });

        // Collect git repos.
        progress.emit(ProgressEvent::ProbeStarted {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::GitRepos,
        });
        let pre = section.items.len();
        collect_git_repos(
            exec,
            &mut section,
            &mut redaction_hints,
            &self.effective_roots,
        );
        let found = section.items.len() - pre;
        progress.emit(ProgressEvent::ProbeFinished {
            inspector: InspectorId::NonRpmSoftware,
            probe: ProbeId::GitRepos,
            outcome: if found > 0 {
                ProbeOutcome::Found { count: found }
            } else {
                ProbeOutcome::Empty
            },
        });

        // Filter ostree-internal /var paths.
        if is_ostree {
            filter_ostree_var_paths(&mut section);
        }

        // Deduplicate items by path, keeping highest confidence.
        deduplicate_items(&mut section);

        let output = InspectorOutput {
            section: SectionData::NonRpmSoftware(section),
            warnings,
            redaction_hints,
        };
        if degraded_reasons.is_empty() {
            Ok(output)
        } else {
            Err(InspectorError::Degraded {
                partial: Box::new(output),
                reason: format!(
                    "non-RPM inspector degraded: {}",
                    degraded_reasons.join("; ")
                ),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Tool availability
// ---------------------------------------------------------------------------

/// Check if a command is available (exit code != 127).
fn probe_command(exec: &dyn Executor, name: &str) -> bool {
    let result = exec.run(name, &["--version"]);
    result.exit_code != 127
}

// ---------------------------------------------------------------------------
// ELF binary scanning
// ---------------------------------------------------------------------------

/// Result of classifying a binary via readelf.
#[derive(Debug)]
struct BinaryClassification {
    lang: String,
    is_static: bool,
    shared_libs: Vec<String>,
}

/// Classify an ELF binary using readelf section headers and dynamic info.
fn classify_binary(exec: &dyn Executor, path: &str) -> Option<BinaryClassification> {
    let sections = exec.run("readelf", &["-S", path]);
    if sections.exit_code != 0 {
        return None;
    }

    let is_go =
        sections.stdout.contains(".note.go.buildid") || sections.stdout.contains(".gopclntab");
    let is_rust = sections.stdout.contains(".rustc");

    let dynamic = exec.run("readelf", &["-d", path]);
    let dynamic_output = if dynamic.exit_code == 0 {
        &dynamic.stdout
    } else {
        ""
    };

    let is_static = dynamic_output.contains("no dynamic section")
        || dynamic_output.is_empty()
        || dynamic.exit_code != 0;

    let mut shared_libs = Vec::new();
    for line in dynamic_output.lines() {
        if line.contains("(NEEDED)")
            && let Some(start) = line.find('[')
            && let Some(end) = line[start..].find(']')
        {
            shared_libs.push(line[start + 1..start + end].to_string());
        }
    }

    let lang = if is_go {
        "go".to_string()
    } else if is_rust {
        "rust".to_string()
    } else {
        "c/c++".to_string()
    };

    Some(BinaryClassification {
        lang,
        is_static,
        shared_libs,
    })
}

/// Extract version from binary using `strings` output.
fn extract_version(exec: &dyn Executor, path: &str) -> String {
    let result = exec.run("strings", &[path]);
    if result.exit_code != 0 {
        return String::new();
    }
    extract_version_from_text(&result.stdout)
}

/// Parse version patterns from text (strings output).
fn extract_version_from_text(text: &str) -> String {
    for line in text.lines() {
        // Try version=1.2.3 or version: 1.2.3 pattern first.
        if line.to_lowercase().contains("version")
            && let Some(v) = extract_semver(line)
        {
            return v;
        }
        // Try go1.21.5 pattern.
        if let Some(pos) = line.find("go")
            && let Some(v) = extract_semver(&line[pos + 2..])
        {
            return v;
        }
    }
    String::new()
}

/// Extract a semver-like version (X.Y.Z or X.Y) from text.
fn extract_semver(text: &str) -> Option<String> {
    let mut start = None;
    let mut dots = 0;

    for (i, ch) in text.char_indices() {
        match ch {
            '0'..='9' => {
                if start.is_none() {
                    start = Some(i);
                }
            }
            '.' if start.is_some() && dots < 2 => {
                dots += 1;
            }
            _ => {
                if let Some(s) = start
                    && dots >= 1
                {
                    let candidate = &text[s..i];
                    let candidate = candidate.trim_end_matches('.');
                    if candidate.contains('.') {
                        return Some(candidate.to_string());
                    }
                }
                start = None;
                dots = 0;
            }
        }
    }
    // Check tail.
    if let Some(s) = start
        && dots >= 1
    {
        let candidate = &text[s..];
        let candidate = candidate.trim_end_matches('.');
        if candidate.contains('.') {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Whether `path` resolves to a regular file whose magic number says
/// `readelf` can read it: an ELF file, or an `ar` archive such as a
/// static library of ELF objects. The walk asks this before it spawns
/// `readelf` or `file`, which on a tree of scripts, licences and message
/// catalogues would otherwise cost two processes per file. A link is
/// followed, as `readelf` follows it. Anything else (a FIFO or device, a
/// dangling link, an unreadable or short file, a machine-state file the
/// gate refuses) is skipped without a warning, as `readelf` failing on
/// it was. The stat first keeps what is a FIFO or device at walk time
/// from being opened at all; `file_magic` checks the file it opens.
fn readelf_can_read(exec: &dyn Executor, path: &str) -> bool {
    let path = Path::new(path);
    exec.file_metadata(path).is_ok_and(|m| m.is_regular())
        && matches!(
            exec.file_magic(path, FinalLink::Follow),
            Ok(FileMagic::Elf | FileMagic::ArArchive)
        )
}

/// Check if a file is an ELF binary using the `file` command.
fn is_elf_binary(exec: &dyn Executor, path: &str) -> bool {
    let result = exec.run("file", &["-b", path]);
    result.exit_code == 0 && result.stdout.contains("ELF")
}

/// Scan configured roots for ELF binaries and classify them with
/// `readelf`, skipping every file in `rpm_owned` (the paths RPM owns).
fn scan_dirs(
    exec: &dyn Executor,
    section: &mut NonRpmSoftwareSection,
    rpm_owned: &HashSet<String>,
    has_file: bool,
    roots: &[String],
) {
    // Ownership sees every root as given, and only the walk is narrowed
    // to one spelling per directory: with `/opt` linked to `/srv`, only
    // `/srv` is walked, and a path RPM recorded as `/opt/...` still needs
    // its `/srv` spelling.
    let roots = resolve_roots(exec, roots);
    let owned = OwnedPaths::new(exec, rpm_owned, &roots);
    let roots = distinct_roots(roots);
    // One set for every root, holding each root's canonical path before
    // any walk starts, so a tree that two roots reach is walked only
    // through the root that is its own. With `/opt` linked to `/srv/opt`,
    // the `/srv` walk does not enter `/srv/opt`, and only the `/opt` walk
    // reaches its files: a path RPM recorded as `/opt/...` matches as
    // walked, one recorded as `/srv/opt/...` matches as it resolves.
    let mut visited: HashSet<String> = roots
        .iter()
        .filter_map(|root| root.canonical.clone())
        .collect();
    for root in &roots {
        let root = root.spelling;
        if exec.read_dir(Path::new(root)).is_err() {
            continue; // silent skip if dir doesn't exist
        }
        walk_for_elf_binaries(exec, root, section, &owned, has_file, root, &mut visited);
    }
}

/// A scan root as given, with its canonical path when it resolves.
struct ScanRoot<'a> {
    spelling: &'a str,
    canonical: Option<String>,
}

/// The scan roots in the order given, each with its canonical path.
fn resolve_roots<'a>(exec: &dyn Executor, roots: &'a [String]) -> Vec<ScanRoot<'a>> {
    roots
        .iter()
        .map(|root| ScanRoot {
            spelling: root,
            canonical: exec
                .resolve_final_target(Path::new(root))
                .ok()
                .map(|real| real.to_string_lossy().into_owned()),
        })
        .collect()
}

/// The scan roots in the order given, keeping one spelling per canonical
/// directory. Two roots naming one directory (`/data/b` a link to
/// `/data/a`) would each be walked from the top, so files directly below
/// them were reported twice and the spelling the rest got depended on
/// argument order. The kept spelling is the canonical one when it is
/// among the roots, else the lexically smallest. A root that does not
/// resolve is kept as given; the walk skips it.
fn distinct_roots<'a>(mut roots: Vec<ScanRoot<'a>>) -> Vec<ScanRoot<'a>> {
    let mut chosen: HashMap<String, &'a str> = HashMap::new();
    for root in &roots {
        let Some(canonical) = &root.canonical else {
            continue;
        };
        let better = |a: &str, b: &str| (a != canonical, a) < (b != canonical, b);
        chosen
            .entry(canonical.clone())
            .and_modify(|kept| {
                if better(root.spelling, kept) {
                    *kept = root.spelling;
                }
            })
            .or_insert(root.spelling);
    }
    let mut emitted: HashSet<String> = HashSet::new();
    roots.retain(|root| match &root.canonical {
        None => true,
        Some(canonical) => chosen[canonical] == root.spelling && emitted.insert(canonical.clone()),
    });
    roots
}

/// A directory's identity as `stat` gives it, following links: its
/// device and inode.
type DirIdentity = (u64, u64);

/// The identity of the directory `dir` resolves to, when it can be read.
fn dir_identity(exec: &dyn Executor, dir: &Path) -> Option<DirIdentity> {
    exec.file_metadata(dir)
        .ok()
        .filter(|meta| meta.is_directory())
        .map(|meta| (meta.dev, meta.ino))
}

/// The paths a walk treats as RPM-owned, matched as `rpm -qf` matches
/// them: by the path RPM recorded, or by its directory's identity (device
/// and inode) and its own name (upstream `lib/fprint.c`). RPM records a
/// file as packaged, and a walk can reach its directory by another
/// spelling: a symlink either way round (`/opt/edr` linked to `/srv/edr`,
/// RPM recording `/opt/edr/agent`, the walk reaching `/srv/edr/agent`),
/// or a bind mount (`/srv/acme` mounted at `/opt/acme`), which no path
/// resolution can see. Only the directory is identified, once per
/// distinct directory and not per file, and the file's own name is kept:
/// a link RPM recorded stays owned by its own name.
struct OwnedPaths<'a> {
    recorded: &'a HashSet<String>,
    /// The names RPM recorded in each directory below a scan root, by the
    /// directory's identity.
    by_directory: HashMap<DirIdentity, HashSet<String>>,
}

impl<'a> OwnedPaths<'a> {
    /// Identify the directory of every recorded path below one of `roots`
    /// (as given or canonical). The walk visits nothing else, so a path
    /// elsewhere needs no identity.
    fn new(exec: &dyn Executor, recorded: &'a HashSet<String>, roots: &[ScanRoot<'_>]) -> Self {
        let prefixes: Vec<&Path> = roots
            .iter()
            .flat_map(|root| [Some(root.spelling), root.canonical.as_deref()])
            .flatten()
            .map(Path::new)
            .collect();
        Self::indexing(exec, recorded, |path| {
            prefixes
                .iter()
                .any(|prefix| path != *prefix && path.starts_with(prefix))
        })
    }

    /// Identify the directory of every recorded entry whose name ends in
    /// `suffix` and whose directory is named `dir_name`, wherever RPM
    /// recorded it: every `*.dist-info` in a `site-packages`, every
    /// `*.gemspec` in a `specifications`. A probe that asks only about
    /// such entries needs no other, and selecting them by name rather
    /// than below the probed directory's spellings also matches a
    /// spelling the probe cannot list: RPM recording the dist-info under
    /// `/usr/lib64/python3.9`, a link to the `/usr/lib/python3.9` the
    /// probe reads, or under a directory bind-mounted at it. The cost is
    /// one stat per distinct directory so named in the RPM file list. A
    /// directory RPM recorded under another name (a `site-packages` it
    /// reaches only as `/opt/py`) is not matched.
    fn entries_named(
        exec: &dyn Executor,
        recorded: &'a HashSet<String>,
        dir_name: &str,
        suffix: &str,
    ) -> Self {
        Self::indexing(exec, recorded, |path| {
            path.parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == dir_name)
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(suffix))
        })
    }

    /// Identify the directory of every recorded path `wanted` accepts,
    /// stat'ing each distinct directory once.
    fn indexing(
        exec: &dyn Executor,
        recorded: &'a HashSet<String>,
        wanted: impl Fn(&Path) -> bool,
    ) -> Self {
        let mut identities: HashMap<&Path, Option<DirIdentity>> = HashMap::new();
        let mut by_directory: HashMap<DirIdentity, HashSet<String>> = HashMap::new();
        for path in recorded.iter().map(Path::new) {
            if !wanted(path) {
                continue;
            }
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                continue;
            };
            let identity = *identities
                .entry(parent)
                .or_insert_with(|| dir_identity(exec, parent));
            if let (Some(identity), Some(name)) = (identity, name.to_str()) {
                by_directory
                    .entry(identity)
                    .or_default()
                    .insert(name.to_string());
            }
        }
        Self {
            recorded,
            by_directory,
        }
    }

    /// Whether RPM owns the entry `name`, reached at `path` in a directory
    /// whose identity is `dir`.
    fn contains_entry(&self, path: &str, dir: Option<DirIdentity>, name: &str) -> bool {
        self.recorded.contains(path)
            || dir.is_some_and(|dir| {
                self.by_directory
                    .get(&dir)
                    .is_some_and(|names| names.contains(name))
            })
    }

    /// Whether RPM owns `path`, identifying its directory here: for a path
    /// the walk did not list, such as where a link resolves.
    fn contains_path(&self, exec: &dyn Executor, path: &Path) -> bool {
        let (Some(text), Some(parent), Some(name)) = (
            path.to_str(),
            path.parent(),
            path.file_name().and_then(|name| name.to_str()),
        ) else {
            return false;
        };
        self.contains_entry(text, dir_identity(exec, parent), name)
    }
}

/// Whether RPM owns the file the walk reached as `name` at `path`, in a
/// directory whose identity is `dir`, by the path as walked or as it
/// resolves. RPM records a file as packaged, and the walk can reach it
/// another way: through a symlinked or bind-mounted directory, or as a
/// link to it (a venv's `bin/python3` is a link to the system
/// interpreter). Resolving reads links and nothing else; the file is not
/// opened, and the resolved path's directory is identified only when it
/// differs from the walked path.
fn rpm_owns_walked_file(
    exec: &dyn Executor,
    owned: &OwnedPaths<'_>,
    dir: Option<DirIdentity>,
    path: &str,
    name: &str,
) -> bool {
    owned.contains_entry(path, dir, name)
        || exec
            .resolve_final_target(Path::new(path))
            .is_ok_and(|real| real != Path::new(path) && owned.contains_path(exec, &real))
}

/// Recursively walk a directory tree looking for ELF binaries.
fn walk_for_elf_binaries(
    exec: &dyn Executor,
    dir: &str,
    section: &mut NonRpmSoftwareSection,
    owned: &OwnedPaths<'_>,
    has_file: bool,
    scan_root: &str,
    visited: &mut HashSet<String>,
) {
    let Some(entries) = read_dir_sorted(exec, dir) else {
        return;
    };
    // Identified once per directory, for the ownership check below.
    let dir_id = dir_identity(exec, Path::new(dir));

    for entry in &entries {
        let child = child_path(dir, entry);

        // Check if this is a directory.
        if exec.read_dir(Path::new(&child)).is_ok() {
            if PRUNE_DIRS.contains(&entry.as_str()) {
                continue;
            }
            if should_skip_directory(exec, &child, scan_root, visited) {
                continue;
            }
            walk_for_elf_binaries(exec, &child, section, owned, has_file, scan_root, visited);
            continue;
        }

        // An RPM-owned file is neither reported nor read, so this comes
        // before the magic check opens it.
        if rpm_owns_walked_file(exec, owned, dir_id, &child, entry) {
            continue;
        }

        // Every check below spawns a process, so only a file readelf can
        // read gets one.
        if !readelf_can_read(exec, &child) {
            continue;
        }

        // Try to classify as ELF binary.
        let rel_path = child.trim_start_matches('/').to_string();

        if let Some(bc) = classify_binary(exec, &child) {
            let version = extract_version(exec, &child);
            section.items.push(NonRpmItem {
                path: rel_path,
                name: entry.clone(),
                method: format!("readelf ({})", bc.lang),
                confidence: "high".to_string(),
                lang: bc.lang,
                r#static: bc.is_static,
                shared_libs: bc.shared_libs,
                version,
                disposition: Disposition::included(),
                ..Default::default()
            });
            continue;
        }

        // Fall back to `file` command for ELF detection.
        if has_file && is_elf_binary(exec, &child) {
            let version = extract_version(exec, &child);
            section.items.push(NonRpmItem {
                path: rel_path,
                name: entry.clone(),
                method: "file scan".to_string(),
                confidence: "low".to_string(),
                version,
                disposition: Disposition::included(),
                ..Default::default()
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Python venv scanning
// ---------------------------------------------------------------------------

/// Scan for Python virtual environments (pyvenv.cfg) under scan roots.
///
/// When `rpm_state` is `Some`, packages matching an installed
/// `python3-<name>` RPM are excluded from each venv's package list.
fn scan_python_venvs(
    exec: &dyn Executor,
    section: &mut NonRpmSoftwareSection,
    warnings: &mut Vec<Warning>,
    rpm_state: Option<&RpmState>,
    roots: &[String],
) {
    let mut pip_fail_count = 0;
    let has_rpm_state = rpm_state.is_some();

    for root in roots {
        let venvs = find_venvs(exec, root);
        for venv in &venvs {
            let packages = scan_venv_packages(exec, &venv.path);
            let pip_packages = if packages.is_empty() {
                // Try dist-info fallback.
                let fallback = scan_dist_info(exec, &venv.path);
                if fallback.is_empty() {
                    pip_fail_count += 1;
                }
                fallback
            } else {
                packages
            };

            // Venv packages are never RPM-owned — the venv isolates them
            // from the system. No RPM filtering needed for venvs.

            let rel_path = venv.path.trim_start_matches('/').to_string();

            // Collect manifest files: look for requirements.txt in the
            // venv parent directory first, then the venv root itself.
            let venv_parent = Path::new(&venv.path).parent().unwrap_or(Path::new("/"));
            let candidates = [
                venv_parent.join("requirements.txt"),
                Path::new(&venv.path).join("requirements.txt"),
            ];
            let mut manifest_files = std::collections::BTreeMap::new();
            for candidate in &candidates {
                if let Ok(content) = exec.read_file(candidate) {
                    manifest_files.insert("requirements.txt".to_string(), content);
                    break;
                }
            }

            // Three-tier confidence:
            // - "high": requirements.txt collected AND rpm_filtered
            // - "medium": dist-info/pip-list detection AND rpm_filtered
            // - "low": no RPM filtering available
            let confidence = if manifest_files.contains_key("requirements.txt") && has_rpm_state {
                "high"
            } else if has_rpm_state {
                "medium"
            } else {
                "low"
            };

            // Detect C extensions in the venv's site-packages.
            let sp_path = find_site_packages_path(exec, &venv.path);
            let has_c_extensions = if !sp_path.is_empty() {
                detect_c_extensions(exec, &sp_path)
            } else {
                false
            };

            section.items.push(NonRpmItem {
                path: rel_path,
                name: Path::new(&venv.path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                method: METHOD_PYTHON_VENV.to_string(),
                confidence: confidence.to_string(),
                system_site_packages: venv.system_site_packages,
                packages: pip_packages,
                manifest_files,
                rpm_filtered: has_rpm_state,
                has_c_extensions,
                disposition: Disposition::included(),
                ..Default::default()
            });
        }
    }

    if pip_fail_count > 0 {
        warnings.push(Warning {
            inspector: "non_rpm_software".to_string(),
            message: "pip list --path failed for venv(s), so package inventory may be \
                      incomplete (dist-info scan used as fallback)."
                .to_string(),
            ..Default::default()
        });
    }
}

struct VenvInfo {
    path: String,
    system_site_packages: bool,
}

/// Find pyvenv.cfg files under a root directory.
fn find_venvs(exec: &dyn Executor, root: &str) -> Vec<VenvInfo> {
    let mut results = Vec::new();
    let mut visited = visited_from(exec, root);
    find_venvs_walk(exec, root, &mut results, root, &mut visited);
    results
}

fn find_venvs_walk(
    exec: &dyn Executor,
    dir: &str,
    results: &mut Vec<VenvInfo>,
    scan_root: &str,
    visited: &mut HashSet<String>,
) {
    let Some(entries) = read_dir_sorted(exec, dir) else {
        return;
    };

    for entry in &entries {
        let child = child_path(dir, entry);
        if entry == "pyvenv.cfg" {
            // Found a venv -- parse its config.
            let system_sp = match exec.read_file(Path::new(&child)) {
                Ok(content) => content.lines().any(|l| {
                    l.trim()
                        .eq_ignore_ascii_case("include-system-site-packages = true")
                }),
                Err(_) => false,
            };
            results.push(VenvInfo {
                path: dir.to_string(),
                system_site_packages: system_sp,
            });
            return; // Don't recurse into venv dirs.
        }

        // Recurse into subdirs, but prune build artifacts.
        if exec.read_dir(Path::new(&child)).is_ok() && !PRUNE_DIRS.contains(&entry.as_str()) {
            if should_skip_directory(exec, &child, scan_root, visited) {
                continue;
            }
            find_venvs_walk(exec, &child, results, scan_root, visited);
        }
    }
}

/// Try `pip list --path` for a venv's site-packages.
fn scan_venv_packages(exec: &dyn Executor, venv_path: &str) -> Vec<PipPackage> {
    let sp_path = find_site_packages_path(exec, venv_path);
    if sp_path.is_empty() {
        return Vec::new();
    }

    let result = exec.run("pip", &["list", "--path", &sp_path, "--format", "json"]);
    if result.exit_code != 0 || result.stdout.trim().is_empty() {
        return Vec::new();
    }

    parse_pip_json(&result.stdout)
}

/// Find a site-packages directory under a venv root.
fn find_site_packages_path(exec: &dyn Executor, root: &str) -> String {
    let mut result = String::new();
    let mut visited = visited_from(exec, root);
    find_site_packages_walk(exec, root, &mut result, root, &mut visited);
    result
}

fn find_site_packages_walk(
    exec: &dyn Executor,
    dir: &str,
    result: &mut String,
    scan_root: &str,
    visited: &mut HashSet<String>,
) {
    if !result.is_empty() {
        return;
    }
    let Some(entries) = read_dir_sorted(exec, dir) else {
        return;
    };
    for entry in &entries {
        let child = format!("{}/{}", dir, entry);
        if exec.read_dir(Path::new(&child)).is_ok() {
            if should_skip_directory(exec, &child, scan_root, visited) {
                continue;
            }
            if entry == "site-packages" {
                *result = child;
                return;
            }
            find_site_packages_walk(exec, &child, result, scan_root, visited);
        }
    }
}

/// Parse pip list JSON output.
fn parse_pip_json(json_str: &str) -> Vec<PipPackage> {
    #[derive(serde::Deserialize)]
    struct PipEntry {
        name: String,
        version: String,
    }

    match serde_json::from_str::<Vec<PipEntry>>(json_str) {
        Ok(entries) => entries
            .into_iter()
            .map(|e| PipPackage {
                name: e.name,
                version: e.version,
                pinned: false,
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Scan dist-info directories inside a venv for package metadata.
fn scan_dist_info(exec: &dyn Executor, venv_path: &str) -> Vec<PipPackage> {
    let mut packages = Vec::new();
    let mut visited = visited_from(exec, venv_path);
    scan_dist_info_walk(exec, venv_path, &mut packages, venv_path, &mut visited);
    packages
}

fn scan_dist_info_walk(
    exec: &dyn Executor,
    dir: &str,
    packages: &mut Vec<PipPackage>,
    scan_root: &str,
    visited: &mut HashSet<String>,
) {
    let Some(entries) = read_dir_sorted(exec, dir) else {
        return;
    };
    for entry in &entries {
        let child = format!("{}/{}", dir, entry);
        if exec.read_dir(Path::new(&child)).is_ok() {
            if should_skip_directory(exec, &child, scan_root, visited) {
                continue;
            }
            if entry == "site-packages" {
                // Scan this site-packages for .dist-info dirs.
                if let Ok(sp_entries) = exec.read_dir(Path::new(&child)) {
                    for sp_entry in &sp_entries {
                        if sp_entry.ends_with(".dist-info") {
                            let (name, version) =
                                parse_dist_info_name(sp_entry.trim_end_matches(".dist-info"));
                            packages.push(PipPackage {
                                name,
                                version,
                                pinned: false,
                            });
                        }
                    }
                }
            } else {
                scan_dist_info_walk(exec, &child, packages, scan_root, visited);
            }
        }
    }
}

/// Split "name-version" into (name, version).
fn parse_dist_info_name(s: &str) -> (String, String) {
    match s.rfind('-') {
        Some(idx) => (s[..idx].to_string(), s[idx + 1..].to_string()),
        None => (s.to_string(), String::new()),
    }
}

/// Detect if a pip environment has C extensions (.so files).
fn detect_c_extensions(exec: &dyn Executor, site_packages_path: &str) -> bool {
    let result = exec.run(
        "find",
        &[
            site_packages_path,
            "-name",
            "*.so",
            "-type",
            "f",
            "-print",
            "-quit",
        ],
    );
    result.exit_code == 0 && !result.stdout.trim().is_empty()
}

// ---------------------------------------------------------------------------
// pip system-level scanning
// ---------------------------------------------------------------------------

/// Scan system-level pip packages via dist-info directories.
///
/// Packages whose dist-info directory RPM owns are excluded from the
/// inventory, matched in `rpm_owned` as `rpm -qf` matches ([`OwnedPaths`]).
/// Every surviving item gets `rpm_filtered: true`.
///
/// When `rpm_owned` is `None` (the RPM file list could not be read) no
/// package is classified: a site-packages directory holding dist-info
/// entries is skipped and one warning is pushed to `warnings`, rather
/// than reporting every RPM-installed Python package as installed with pip.
fn scan_pip_packages(
    exec: &dyn Executor,
    section: &mut NonRpmSoftwareSection,
    warnings: &mut Vec<Warning>,
    is_ostree: bool,
    rpm_owned: Option<&HashSet<String>>,
) {
    let mut skipped_without_ownership = false;
    // Built once, at the first site-packages directory that needs it.
    let mut owned: Option<OwnedPaths<'_>> = None;
    for site in distinct_site_packages(exec, is_ostree) {
        let SitePackages {
            dir: sp_dir,
            identity: sp_identity,
            entries: sp_entries,
        } = site;
        let Some(rpm_owned) = rpm_owned else {
            skipped_without_ownership = true;
            continue;
        };
        // Ownership is read from the RPM file list, by the dist-info
        // directory's own path, not by name: a user-installed
        // `requests` in /usr/local is not the `python3-requests` RPM.
        let owned = owned.get_or_insert_with(|| {
            OwnedPaths::entries_named(exec, rpm_owned, SITE_PACKAGES, DIST_INFO_SUFFIX)
        });

        // Collect ALL user-managed packages from this site-packages
        // directory into a single NonRpmItem. Emitting one item per
        // dist-info caused dedup to collapse to a single package.
        let mut packages = Vec::new();
        for sp_entry in &sp_entries {
            if sp_entry.ends_with(DIST_INFO_SUFFIX) {
                let dist_info_path = format!("{}/{}", sp_dir, sp_entry);
                if owned.contains_entry(&dist_info_path, sp_identity, sp_entry) {
                    continue;
                }
                let (name, version) =
                    parse_dist_info_name(sp_entry.trim_end_matches(DIST_INFO_SUFFIX));
                packages.push(PipPackage {
                    name,
                    version,
                    pinned: false,
                });
            }
        }

        if !packages.is_empty() {
            // Dist-info detection, RPM-filtered: medium. High needs a
            // collected requirements.txt, which system site-packages
            // never has.
            let confidence = "medium";

            // Detect C extensions in system site-packages.
            let has_c_extensions = detect_c_extensions(exec, &sp_dir);

            section.items.push(NonRpmItem {
                path: sp_dir.trim_start_matches('/').to_string(),
                name: "system-pip".to_string(),
                method: METHOD_PIP_DIST_INFO.to_string(),
                confidence: confidence.to_string(),
                packages,
                rpm_filtered: true,
                has_c_extensions,
                disposition: Disposition::included(),
                ..Default::default()
            });
        }
    }

    if skipped_without_ownership {
        warnings.push(Warning {
            inspector: "non_rpm_software".to_string(),
            message: PIP_SCAN_SKIPPED_NO_OWNERSHIP_WARNING.to_string(),
            ..Default::default()
        });
    }
}

/// A system site-packages directory holding at least one dist-info.
struct SitePackages {
    /// The spelling the probe reports it under.
    dir: String,
    identity: Option<DirIdentity>,
    entries: Vec<String>,
}

/// Every system site-packages directory holding a dist-info, once each.
///
/// One directory can be reached by two spellings: `/usr/lib/python3.9`
/// and `/usr/lib64/python3.9` are distinct directories on RHEL, but one
/// can be a link to the other, or a bind mount. Listed under both, every
/// package in it would be reported twice. Directories are told apart by
/// identity (device and inode), as [`OwnedPaths`] does, and each is kept
/// under its canonical spelling when that is one of those listed, else
/// the first listed. A directory that cannot be stat'ed is kept as is.
fn distinct_site_packages(exec: &dyn Executor, is_ostree: bool) -> Vec<SitePackages> {
    let search_roots = &[
        "/usr/lib/python3",
        "/usr/lib64/python3",
        "/usr/local/lib/python3",
    ];

    let mut found: Vec<SitePackages> = Vec::new();
    for search_root in search_roots {
        let parent_dir = Path::new(search_root)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let prefix = Path::new(search_root)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        let Ok(entries) = exec.read_dir(Path::new(&parent_dir)) else {
            continue;
        };

        for entry in &entries {
            if !entry.starts_with(&prefix) {
                continue;
            }
            let sp_dir = format!("{parent_dir}/{entry}/{SITE_PACKAGES}");
            let Ok(sp_entries) = exec.read_dir(Path::new(&sp_dir)) else {
                continue;
            };
            if is_ostree && sp_dir.starts_with("/var/") {
                continue;
            }
            if !sp_entries.iter().any(|e| e.ends_with(DIST_INFO_SUFFIX)) {
                continue;
            }
            let identity = dir_identity(exec, Path::new(&sp_dir));
            let is_canonical = |dir: &str| {
                exec.resolve_final_target(Path::new(dir))
                    .is_ok_and(|real| real == Path::new(dir))
            };
            let seen = identity.and_then(|id| found.iter().position(|f| f.identity == Some(id)));
            match seen {
                Some(i) => {
                    if !is_canonical(&found[i].dir) && is_canonical(&sp_dir) {
                        found[i].dir = sp_dir;
                        found[i].entries = sp_entries;
                    }
                }
                None => found.push(SitePackages {
                    dir: sp_dir,
                    identity,
                    entries: sp_entries,
                }),
            }
        }
    }
    found
}

// ---------------------------------------------------------------------------
// npm scanning
// ---------------------------------------------------------------------------

/// Scan for npm packages via package-lock.json files, with a fallback
/// pass for package.json-only projects.
///
/// Emits one `NonRpmItem` per project directory (not per package).
/// Individual packages are stored in the `packages` vec as
/// `LanguagePackage` entries; raw lockfile and package.json content
/// is captured in `manifest_files` for downstream rendering.
fn scan_npm_packages(
    exec: &dyn Executor,
    section: &mut NonRpmSoftwareSection,
    is_ostree: bool,
    roots: &[String],
) {
    // Collect paths that have a lockfile so the manifest-only pass can skip them.
    let mut lockfile_paths: HashSet<String> = HashSet::new();

    for root in roots {
        let mut visited = visited_from(exec, root);
        find_files_matching(
            exec,
            root,
            "package-lock.json",
            root,
            &mut visited,
            &mut |lockfile_path| {
                let project_dir = Path::new(lockfile_path).parent().unwrap_or(Path::new("/"));
                let rel_path = project_dir
                    .to_string_lossy()
                    .trim_start_matches('/')
                    .to_string();
                if is_ostree && rel_path.starts_with("var/") {
                    return;
                }

                lockfile_paths.insert(rel_path.clone());

                let mut manifest_files = BTreeMap::new();
                let mut packages = Vec::new();

                // Collect lockfile content and parse packages.
                if let Ok(content) = exec.read_file(Path::new(lockfile_path)) {
                    manifest_files.insert("package-lock.json".to_string(), content.clone());
                    packages = parse_package_lock(&content)
                        .into_iter()
                        .map(|p| LanguagePackage {
                            name: p.name,
                            version: p.version,
                            pinned: false,
                        })
                        .collect();
                }

                // Collect package.json if present.
                let pkg_json_path = project_dir.join("package.json");
                if let Ok(content) = exec.read_file(&pkg_json_path) {
                    manifest_files.insert("package.json".to_string(), content);
                }

                // High confidence renders an active `COPY` of both manifests
                // and `npm ci`, and `npm ci` refuses to run without both
                // (npm 11: `EUSAGE`, with either file alone). So only a
                // project whose two manifests were both read is high; a
                // lockfile alone, or a failed read of either file, renders
                // the commented form for the operator to finish.
                let confidence = if manifest_files.contains_key("package-lock.json")
                    && manifest_files.contains_key("package.json")
                {
                    "high"
                } else {
                    "medium"
                };

                section.items.push(NonRpmItem {
                    path: rel_path,
                    name: project_dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    method: METHOD_NPM_LOCKFILE.to_string(),
                    confidence: confidence.to_string(),
                    disposition: Disposition::included(),
                    packages,
                    manifest_files,
                    ..Default::default()
                });
            },
        );
    }

    // Fallback: scan for package.json without a lockfile.
    for root in roots {
        let mut visited = visited_from(exec, root);
        find_files_matching(
            exec,
            root,
            "package.json",
            root,
            &mut visited,
            &mut |manifest_path| {
                let project_dir = Path::new(manifest_path).parent().unwrap_or(Path::new("/"));
                let rel_path = project_dir
                    .to_string_lossy()
                    .trim_start_matches('/')
                    .to_string();
                if is_ostree && rel_path.starts_with("var/") {
                    return;
                }

                // Skip if a lockfile-based item already exists for this path.
                if lockfile_paths.contains(&rel_path) {
                    return;
                }

                let mut manifest_files = BTreeMap::new();
                let mut packages = Vec::new();

                if let Ok(content) = exec.read_file(Path::new(manifest_path)) {
                    manifest_files.insert("package.json".to_string(), content.clone());
                    packages = parse_package_json(&content);
                }

                section.items.push(NonRpmItem {
                    path: rel_path,
                    name: project_dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    method: METHOD_NPM_MANIFEST.to_string(),
                    confidence: "low".to_string(),
                    disposition: Disposition::included(),
                    packages,
                    manifest_files,
                    ..Default::default()
                });
            },
        );
    }
}

struct NpmPackage {
    name: String,
    version: String,
}

/// Parse package-lock.json to extract dependency names and versions.
fn parse_package_lock(content: &str) -> Vec<NpmPackage> {
    let mut packages = Vec::new();

    let parsed: serde_json::Value = match serde_json::from_str(content) {
        Ok(v) => v,
        Err(_) => return packages,
    };

    // lockfileVersion 3: packages map with "node_modules/..." keys.
    if let Some(pkgs) = parsed.get("packages").and_then(|p| p.as_object()) {
        for (key, value) in pkgs {
            if key.is_empty() {
                continue; // Skip root entry.
            }
            let name = key.strip_prefix("node_modules/").unwrap_or(key).to_string();
            let version = value
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            packages.push(NpmPackage { name, version });
        }
    }
    // lockfileVersion 1/2: dependencies map.
    else if let Some(deps) = parsed.get("dependencies").and_then(|d| d.as_object()) {
        for (name, value) in deps {
            let version = value
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            packages.push(NpmPackage {
                name: name.clone(),
                version,
            });
        }
    }

    packages
}

/// Parse package.json to extract dependency names and versions.
///
/// Extracts from both `dependencies` and `devDependencies` objects.
/// Version strings are stored as-is (may be ranges like `^1.2.3`).
fn parse_package_json(content: &str) -> Vec<LanguagePackage> {
    let mut packages = Vec::new();

    let parsed: serde_json::Value = match serde_json::from_str(content) {
        Ok(v) => v,
        Err(_) => return packages,
    };

    for section in &["dependencies", "devDependencies"] {
        if let Some(deps) = parsed.get(*section).and_then(|d| d.as_object()) {
            for (name, version_val) in deps {
                let version = version_val.as_str().unwrap_or("").to_string();
                packages.push(LanguagePackage {
                    name: name.clone(),
                    version,
                    pinned: false,
                });
            }
        }
    }

    packages
}

// ---------------------------------------------------------------------------
// npm global package scanning
// ---------------------------------------------------------------------------

/// Scan for globally-installed npm packages via `npm list -g` and directory walk.
///
/// Discovers npm global prefixes, merges results from `npm list -g --json`
/// (high confidence) and directory walk of `<prefix>/<pkg>/package.json`
/// (medium confidence), filters out RPM-owned packages, and produces one
/// `NonRpmItem` per prefix that has packages.
fn scan_npm_global_packages(exec: &dyn Executor, section: &mut NonRpmSoftwareSection) {
    let (prefixes, npm_root) = discover_npm_global_prefixes(exec);
    if prefixes.is_empty() {
        return;
    }

    let npm_list_packages = parse_npm_list_global(exec);

    for prefix in &prefixes {
        let dir_walk_packages = walk_npm_global_prefix(exec, prefix);

        // Only merge npm list results into the prefix that `npm root -g`
        // reported. Other prefixes use directory walk only — npm list
        // reflects the root prefix's package tree, not theirs.
        let is_npm_root = npm_root.as_deref() == Some(prefix.as_str());
        let npm_list_for_prefix = if is_npm_root {
            &npm_list_packages
        } else {
            &None
        };

        let merged = merge_npm_global_packages(npm_list_for_prefix, &dir_walk_packages);
        let filtered = rpm_filter_npm_globals(exec, &merged, prefix);

        if filtered.is_empty() {
            continue;
        }

        let confidence = if is_npm_root && npm_list_packages.is_some() {
            "high"
        } else {
            "medium"
        };

        // Strip every leading '/' to match the relative-path convention the
        // other language environment detectors use. `strip_prefix` removes
        // only one, so a doubled root would survive into the snapshot.
        let path = prefix.trim_start_matches('/').to_string();

        section.items.push(NonRpmItem {
            path,
            name: format!("npm-globals-{}", env_hash(prefix)),
            method: METHOD_NPM_GLOBAL.to_string(),
            confidence: confidence.to_string(),
            lang: "npm".to_string(),
            packages: filtered,
            disposition: Disposition::included(),
            ..Default::default()
        });
    }
}

/// Discover npm global prefix directories.
///
/// Runs `npm root -g` for the actual prefix, then checks well-known
/// fallback paths. Returns a deduplicated list of existing directories
/// and the npm root prefix (the one returned by `npm root -g`), if any.
fn discover_npm_global_prefixes(exec: &dyn Executor) -> (Vec<String>, Option<String>) {
    let mut prefixes = Vec::new();
    let mut npm_root = None;

    let result = exec.run("npm", &["root", "-g"]);
    if result.exit_code == 0 {
        let path = result.stdout.trim().to_string();
        if !path.is_empty() {
            npm_root = Some(path.clone());
            prefixes.push(path);
        }
    }

    for fallback in &["/usr/lib/node_modules", "/usr/local/lib/node_modules"] {
        if !prefixes.contains(&fallback.to_string()) {
            let check = exec.run("test", &["-d", fallback]);
            if check.exit_code == 0 {
                prefixes.push(fallback.to_string());
            }
        }
    }

    (prefixes, npm_root)
}

/// Parse `npm list -g --json` output for package names and versions.
///
/// Returns `None` if npm is unavailable or the command fails.
fn parse_npm_list_global(exec: &dyn Executor) -> Option<HashMap<String, String>> {
    let result = exec.run("npm", &["list", "-g", "--json"]);
    if result.exit_code != 0 {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(&result.stdout).ok()?;
    let deps = parsed.get("dependencies")?.as_object()?;
    let mut packages = HashMap::new();
    for (name, info) in deps {
        if let Some(version) = info.get("version").and_then(|v| v.as_str()) {
            packages.insert(name.clone(), version.to_string());
        }
    }
    Some(packages)
}

/// Walk an npm global prefix directory for installed packages.
///
/// Discovers unscoped packages (`<prefix>/<pkg>/package.json`) and
/// scoped packages (`<prefix>/@scope/<pkg>/package.json`).
fn walk_npm_global_prefix(exec: &dyn Executor, prefix: &str) -> Vec<LanguagePackage> {
    let mut packages = Vec::new();
    let result = exec.run("ls", &["-1", prefix]);
    if result.exit_code != 0 {
        return packages;
    }

    for entry in result.stdout.lines() {
        let entry = entry.trim();
        if entry.is_empty() || entry.starts_with('.') {
            continue;
        }
        if entry.starts_with('@') {
            // Scoped package: walk @scope/ for sub-packages.
            let scope_path = format!("{}/{}", prefix, entry);
            let scope_result = exec.run("ls", &["-1", &scope_path]);
            if scope_result.exit_code == 0 {
                for sub in scope_result.stdout.lines() {
                    let sub = sub.trim();
                    if sub.is_empty() || sub.starts_with('.') {
                        continue;
                    }
                    let pkg_name = format!("{}/{}", entry, sub);
                    if let Some(pkg) = read_npm_package_json(exec, prefix, &pkg_name) {
                        packages.push(pkg);
                    }
                }
            }
        } else if let Some(pkg) = read_npm_package_json(exec, prefix, entry) {
            packages.push(pkg);
        }
    }

    packages
}

/// Read a package.json from an npm global prefix to extract name and version.
fn read_npm_package_json(
    exec: &dyn Executor,
    prefix: &str,
    pkg_name: &str,
) -> Option<LanguagePackage> {
    let pkg_json_path = format!("{}/{}/package.json", prefix, pkg_name);
    let content = exec.read_file(Path::new(&pkg_json_path)).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&content).ok()?;
    let name = parsed.get("name")?.as_str()?.to_string();
    let version = parsed
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some(LanguagePackage {
        name,
        version,
        pinned: false,
    })
}

/// Merge npm list results with directory walk results.
///
/// npm list entries take priority per package name (higher confidence).
fn merge_npm_global_packages(
    npm_list: &Option<HashMap<String, String>>,
    dir_walk: &[LanguagePackage],
) -> Vec<LanguagePackage> {
    let mut merged: HashMap<String, LanguagePackage> = HashMap::new();

    // Directory walk entries first (lower priority).
    for pkg in dir_walk {
        merged.insert(pkg.name.clone(), pkg.clone());
    }

    // npm list entries override (higher priority).
    if let Some(npm_list) = npm_list {
        for (name, version) in npm_list {
            merged.insert(
                name.clone(),
                LanguagePackage {
                    name: name.clone(),
                    version: version.clone(),
                    pinned: false,
                },
            );
        }
    }

    let mut result: Vec<LanguagePackage> = merged.into_values().collect();
    result.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

/// Filter out npm global packages whose install path is owned by an RPM.
fn rpm_filter_npm_globals(
    exec: &dyn Executor,
    packages: &[LanguagePackage],
    prefix: &str,
) -> Vec<LanguagePackage> {
    packages
        .iter()
        .filter(|pkg| {
            let pkg_path = format!("{}/{}", prefix, pkg.name);
            let result = exec.run("rpm", &["-qf", &pkg_path]);
            // Keep if NOT owned by an RPM.
            result.exit_code != 0
        })
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// gem scanning
// ---------------------------------------------------------------------------

/// Scan for gem packages via Gemfile.lock files.
fn scan_gem_packages(
    exec: &dyn Executor,
    section: &mut NonRpmSoftwareSection,
    is_ostree: bool,
    roots: &[String],
) {
    for root in roots {
        let mut visited = visited_from(exec, root);
        find_files_matching(
            exec,
            root,
            "Gemfile.lock",
            root,
            &mut visited,
            &mut |lockfile_path| {
                let project_dir = Path::new(lockfile_path).parent().unwrap_or(Path::new("/"));
                let rel_path = project_dir
                    .to_string_lossy()
                    .trim_start_matches('/')
                    .to_string();
                if is_ostree && rel_path.starts_with("var/") {
                    return;
                }

                let mut manifest_files = BTreeMap::new();
                let mut packages = Vec::new();

                // Collect lockfile content and parse packages.
                if let Ok(content) = exec.read_file(Path::new(lockfile_path)) {
                    manifest_files.insert("Gemfile.lock".to_string(), content.clone());
                    packages = parse_gemfile_lock(&content)
                        .into_iter()
                        .map(|g| LanguagePackage {
                            name: g.name,
                            version: g.version,
                            pinned: false,
                        })
                        .collect();
                }

                // Collect Gemfile if present.
                let gemfile_path = project_dir.join("Gemfile");
                if let Ok(content) = exec.read_file(&gemfile_path) {
                    manifest_files.insert("Gemfile".to_string(), content);
                }

                section.items.push(NonRpmItem {
                    path: rel_path,
                    name: project_dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    method: METHOD_GEM_LOCKFILE.to_string(),
                    confidence: "high".to_string(),
                    disposition: Disposition::included(),
                    packages,
                    manifest_files,
                    ..Default::default()
                });
            },
        );
    }
}

struct GemPackage {
    name: String,
    version: String,
}

/// Parse Gemfile.lock to extract gem names and versions from the specs section.
fn parse_gemfile_lock(content: &str) -> Vec<GemPackage> {
    let mut gems = Vec::new();
    let mut in_specs = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "specs:" {
            in_specs = true;
            continue;
        }
        if in_specs {
            // Specs entries are indented with 4 spaces (top-level gems).
            // Sub-dependencies are indented with 6 spaces — skip them.
            if !line.starts_with("    ") || line.starts_with("      ") {
                if !trimmed.is_empty() && !line.starts_with(' ') {
                    in_specs = false; // Left the specs block.
                }
                continue;
            }
            // Parse "    name (version)"
            let parts: Vec<&str> = trimmed.splitn(2, ' ').collect();
            if parts.len() == 2 {
                let name = parts[0].to_string();
                let version = parts[1]
                    .trim_start_matches('(')
                    .trim_end_matches(')')
                    .to_string();
                gems.push(GemPackage { name, version });
            }
        }
    }

    gems
}

/// Scan for system-installed gems via `gem list --local`.
///
/// Only runs if the `gem` command is available. Leaves out default gems,
/// which ship with Ruby ([`parse_gem_list_line`]), and filters out gems
/// whose gemspec RPM owns, matched in `rpm_owned` as `rpm -qf` matches
/// ([`OwnedPaths`]). Emits a single `NonRpmItem` with method
/// `"gem system"` if any non-RPM gems are found.
///
/// When `rpm_owned` is `None` (the RPM file list could not be read) no
/// gem is classified: the probe emits no item and pushes a warning to
/// `warnings`, rather than reporting every RPM-installed gem as installed
/// with `gem`.
fn scan_system_gems(
    exec: &dyn Executor,
    section: &mut NonRpmSoftwareSection,
    warnings: &mut Vec<Warning>,
    rpm_owned: Option<&HashSet<String>>,
) {
    // Check if gem is available.
    let probe = exec.run("gem", &["--version"]);
    if !probe.success() {
        return;
    }

    // Get the gem directory path early so we can use it for both
    // the NonRpmItem.path field and RPM filtering.
    let gemdir_result = exec.run("gem", &["environment", "gemdir"]);
    if !gemdir_result.success() {
        return;
    }
    let gemdir = gemdir_result.stdout.trim();
    if gemdir.is_empty() {
        return;
    }

    let result = exec.run("gem", &["list", "--local", "--no-details"]);
    if !result.success() {
        return;
    }

    let mut packages: Vec<LanguagePackage> = result
        .stdout
        .lines()
        .flat_map(parse_gem_list_line)
        .collect();

    if packages.is_empty() {
        return;
    }

    let Some(rpm_owned) = rpm_owned else {
        warnings.push(Warning {
            inspector: "non_rpm_software".to_string(),
            message: GEM_SCAN_SKIPPED_NO_OWNERSHIP_WARNING.to_string(),
            ..Default::default()
        });
        return;
    };
    filter_rpm_owned_gems_with_gemdir(exec, rpm_owned, &mut packages, gemdir);

    // RPM-filtered: medium.
    let confidence = "medium";

    // Strip every leading '/' to match the relative-path convention used by
    // other language environment detectors. `strip_prefix` removes only one,
    // so a doubled root would survive into the snapshot.
    let path = gemdir.trim_start_matches('/').to_string();

    section.items.push(NonRpmItem {
        path,
        name: "system-gems".to_string(),
        method: METHOD_GEM_SYSTEM.to_string(),
        confidence: confidence.to_string(),
        disposition: Disposition::included(),
        packages,
        rpm_filtered: true,
        ..Default::default()
    });
}

/// Parse one `gem list --local --no-details` line, `name (v1, v2, ...)`,
/// into one package per installed version that is not a default gem.
/// Versions installed side by side are separate installs, each with its
/// own gemspec, so each is kept.
///
/// A default gem ships with Ruby itself, so `gem list` marks it
/// `default: <version>` (`bundler (default: 2.4.19)`, or
/// `json (2.6.3, default: 2.6.1)` when a newer copy was installed beside
/// it). The image's Ruby brings its own, so a default version is never an
/// install candidate, and its gemspec is not in the `specifications/`
/// directory the ownership check reads. A gem whose only version is the
/// default yields nothing.
fn parse_gem_list_line(line: &str) -> Vec<LanguagePackage> {
    let Some((name, rest)) = line.trim().split_once(' ') else {
        return Vec::new();
    };
    rest.trim()
        .trim_start_matches('(')
        .trim_end_matches(')')
        .split(',')
        .map(str::trim)
        .filter(|v| !v.starts_with(GEM_DEFAULT_VERSION_PREFIX))
        .map(|version| LanguagePackage {
            name: name.to_string(),
            version: version.to_string(),
            pinned: false,
        })
        .collect()
}

/// Filter out gems whose gemspec RPM owns, by the paths in `rpm_owned`.
fn filter_rpm_owned_gems_with_gemdir(
    exec: &dyn Executor,
    rpm_owned: &HashSet<String>,
    packages: &mut Vec<LanguagePackage>,
    gemdir: &str,
) {
    let spec_dir = format!("{gemdir}/{GEM_SPECIFICATIONS}");
    let owned = OwnedPaths::entries_named(exec, rpm_owned, GEM_SPECIFICATIONS, GEMSPEC_SUFFIX);
    let spec_identity = dir_identity(exec, Path::new(&spec_dir));
    packages.retain(|pkg| {
        let spec_name = format!("{}-{}{GEMSPEC_SUFFIX}", pkg.name, pkg.version);
        let spec_path = format!("{}/{}", spec_dir, spec_name);
        !owned.contains_entry(&spec_path, spec_identity, &spec_name)
    });
}

// ---------------------------------------------------------------------------
// .env file collection
// ---------------------------------------------------------------------------

/// Collect .env files from scan roots.
///
/// A file the machine-state read gate refuses (a `.env` linked to a key)
/// gets no row and no redaction hint, and a degraded reason; any other
/// read error keeps today's empty-content row.
fn collect_env_files(
    exec: &dyn Executor,
    section: &mut NonRpmSoftwareSection,
    redaction_hints: &mut Vec<RedactionHint>,
    roots: &[String],
    degraded_reasons: &mut Vec<String>,
) {
    for root in roots {
        for env_name in ENV_FILE_NAMES {
            let mut visited = visited_from(exec, root);
            find_files_matching(exec, root, env_name, root, &mut visited, &mut |path| {
                let content = match exec.read_file(Path::new(path)) {
                    Ok(content) => content,
                    Err(e) if inspectah_core::machine_state::refusal(&e).is_some() => {
                        degraded_reasons.push(inspectah_core::machine_state::left_out_reason(path));
                        return;
                    }
                    Err(_) => String::new(),
                };
                let rel_path = path.trim_start_matches('/').to_string();

                // Flag env file content for redaction.
                for line in content.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') {
                        continue;
                    }
                    let before_value = trimmed.split('=').next().unwrap_or(trimmed);
                    let upper = before_value.to_uppercase();
                    if !SECRET_PATTERNS.iter().any(|p| upper.contains(p)) {
                        continue;
                    }
                    redaction_hints.push(match super::assigned_name(trimmed) {
                        Some(name) => RedactionHint {
                            path: rel_path.clone(),
                            reason: format!(
                                "environment variable '{name}' in .env file may contain a secret"
                            ),
                            confidence: Some(Confidence::High),
                        },
                        // Medium, which redaction never clears: with no
                        // name it cannot check that the value was replaced.
                        None => RedactionHint {
                            path: rel_path.clone(),
                            reason: UNNAMED_ENV_LINE_REASON.into(),
                            confidence: Some(Confidence::Medium),
                        },
                    });
                }

                section.env_files.push(ConfigFileEntry {
                    path: rel_path,
                    kind: ConfigFileKind::Unowned,
                    category: ConfigCategory::Environment,
                    content,
                    ..Default::default()
                });
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Git repo collection
// ---------------------------------------------------------------------------

/// Collect git repos by finding .git/config files.
fn collect_git_repos(
    exec: &dyn Executor,
    section: &mut NonRpmSoftwareSection,
    redaction_hints: &mut Vec<RedactionHint>,
    roots: &[String],
) {
    for root in roots {
        let mut visited = visited_from(exec, root);
        find_git_configs(exec, root, section, redaction_hints, root, &mut visited);
    }
}

fn find_git_configs(
    exec: &dyn Executor,
    dir: &str,
    section: &mut NonRpmSoftwareSection,
    redaction_hints: &mut Vec<RedactionHint>,
    scan_root: &str,
    visited: &mut HashSet<String>,
) {
    let Some(entries) = read_dir_sorted(exec, dir) else {
        return;
    };

    for entry in &entries {
        let child = child_path(dir, entry);
        if entry == ".git" {
            // Found a git repo -- extract remote URL from config.
            let config_path = child_path(&child, "config");
            let remote_url = match exec.read_file(Path::new(&config_path)) {
                Ok(content) => extract_git_remote_url(&content),
                Err(_) => String::new(),
            };

            let rel_path = dir
                .trim_end_matches('/')
                .trim_start_matches('/')
                .to_string();

            // Flag if remote URL contains embedded credentials.
            if remote_url.contains('@') && remote_url.contains("://") {
                // Pattern: https://user:pass@host/...
                if let Some(proto_rest) = remote_url.split("://").nth(1)
                    && proto_rest.contains('@')
                    && proto_rest.contains(':')
                {
                    redaction_hints.push(RedactionHint {
                        path: format!("{}/config", rel_path),
                        reason: "git remote URL may contain embedded credentials".to_string(),
                        confidence: Some(Confidence::Medium),
                    });
                }
            }

            section.items.push(NonRpmItem {
                path: rel_path,
                name: Path::new(dir)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                method: "git repo".to_string(),
                confidence: "high".to_string(),
                git_remote: remote_url,
                disposition: Disposition::included(),
                ..Default::default()
            });
            continue; // Don't recurse into .git.
        }

        // Recurse into subdirs.
        if exec.read_dir(Path::new(&child)).is_ok() && !PRUNE_DIRS.contains(&entry.as_str()) {
            if should_skip_directory(exec, &child, scan_root, visited) {
                continue;
            }
            find_git_configs(exec, &child, section, redaction_hints, scan_root, visited);
        }
    }
}

/// Extract the remote "origin" URL from a git config file.
fn extract_git_remote_url(content: &str) -> String {
    let mut in_origin = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "[remote \"origin\"]" {
            in_origin = true;
            continue;
        }
        if in_origin {
            if trimmed.starts_with('[') {
                break; // New section.
            }
            if let Some(url) = trimmed.strip_prefix("url = ") {
                return url.trim().to_string();
            }
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// Post-processing
// ---------------------------------------------------------------------------

/// Filter ostree-internal /var paths from items.
fn filter_ostree_var_paths(section: &mut NonRpmSoftwareSection) {
    section.items.retain(|item| {
        !OSTREE_VAR_INTERNALS
            .iter()
            .any(|internal| path_is_within(&item.path, internal))
    });
}

/// Map a detection method to its ecosystem bucket for deduplication.
///
/// Language environments (pip, npm, gem) use distinct ecosystems so a
/// directory containing both `package-lock.json` and `Gemfile.lock`
/// produces two separate items. Binary detection methods all map to
/// "binary" so the same file detected via `file scan` and `readelf`
/// still collapses.
fn dedup_ecosystem(method: &str) -> &str {
    if method == METHOD_PIP_DIST_INFO || method == METHOD_PYTHON_VENV {
        "pip"
    } else if method == METHOD_NPM_LOCKFILE
        || method == METHOD_NPM_MANIFEST
        || method == METHOD_NPM_GLOBAL
    {
        "npm"
    } else if method == METHOD_GEM_LOCKFILE || method == METHOD_GEM_SYSTEM {
        "gem"
    } else {
        "binary"
    }
}

/// Deduplicate items by (ecosystem, path), keeping the highest-confidence entry.
///
/// Keying on ecosystem + path prevents cross-ecosystem collisions: a project
/// directory containing both `package-lock.json` and `Gemfile.lock` produces
/// two distinct environments that must not collapse into one. Binary detection
/// methods all share the "binary" ecosystem so same-file duplicates still merge.
fn deduplicate_items(section: &mut NonRpmSoftwareSection) {
    let confidence_rank = |c: &str| -> i32 {
        match c {
            "high" => 2,
            "medium" => 1,
            _ => 0,
        }
    };

    // Key: (ecosystem, path) — includes ecosystem to avoid cross-ecosystem collapse.
    let mut seen: HashMap<(String, String), (usize, i32)> = HashMap::new();
    let mut order = Vec::new();

    for (i, item) in section.items.iter().enumerate() {
        let rank = confidence_rank(&item.confidence);
        let eco = dedup_ecosystem(&item.method).to_string();
        let key = (eco, item.path.clone());
        match seen.get(&key) {
            None => {
                order.push(key.clone());
                seen.insert(key, (i, rank));
            }
            Some(&(_, existing_rank)) => {
                if rank > existing_rank {
                    seen.insert(key, (i, rank));
                }
            }
        }
    }

    let items = std::mem::take(&mut section.items);
    section.items = order
        .iter()
        .filter_map(|key| seen.get(key).map(|&(idx, _)| items[idx].clone()))
        .collect();
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// A walk's `visited` set, holding the canonical path of the scan root it
/// starts from, so a link back to the root does not walk it a second time.
fn visited_from(exec: &dyn Executor, root: &str) -> HashSet<String> {
    exec.resolve_final_target(Path::new(root))
        .map(|real| HashSet::from([real.to_string_lossy().into_owned()]))
        .unwrap_or_default()
}

/// The entries of `dir` in sorted order, or `None` when it cannot be
/// listed. Every walk that records directories in a visited set lists
/// through this: when one tree is reachable by two names (a venv's `lib`
/// and its `lib64` link), the walk keeps the name it meets first, and the
/// filesystem's listing order varies between hosts. Sorting makes the
/// kept name, and so each item's path and identity, the same everywhere.
fn read_dir_sorted(exec: &dyn Executor, dir: &str) -> Option<Vec<String>> {
    let mut entries = exec.read_dir(Path::new(dir)).ok()?;
    entries.sort_unstable();
    Some(entries)
}

/// Check whether a recursive walk should skip a directory it is about to
/// enter, and record the directory as entered when it should not.
///
/// Every directory entered goes into `visited` by its canonical path, a
/// regular directory as well as a symlinked one, so one tree reached two
/// ways is walked once: a venv's `lib` and its `lib64` link to it, or two
/// links to one target. Recording only the links let the real directory
/// and its link both be walked, and both copies reached the snapshot.
///
/// Returns `true` (skip) when:
/// - The path is a symlink resolving outside `scan_root` (escape)
/// - Its canonical path was already visited (a second route or a cycle)
/// - Symlink resolution fails (fail closed -- dangling or broken chain)
///
/// A regular directory whose canonical path cannot be read is entered.
fn should_skip_directory(
    exec: &dyn Executor,
    path: &str,
    scan_root: &str,
    visited: &mut HashSet<String>,
) -> bool {
    let is_symlink = exec.read_link(Path::new(path)).is_ok();

    let resolved = match exec.resolve_final_target(Path::new(path)) {
        Ok(p) => p.to_string_lossy().into_owned(),
        // Fail closed on a dangling or broken link chain.
        Err(_) => return is_symlink,
    };

    // Reject link targets outside the scan root (component-aware check).
    if is_symlink && !Path::new(&resolved).starts_with(scan_root) {
        return true;
    }

    !visited.insert(resolved)
}

/// Recursively find files matching a specific filename under a root.
fn find_files_matching(
    exec: &dyn Executor,
    root: &str,
    filename: &str,
    scan_root: &str,
    visited: &mut HashSet<String>,
    handler: &mut impl FnMut(&str),
) {
    let Some(entries) = read_dir_sorted(exec, root) else {
        return;
    };

    for entry in &entries {
        let child = child_path(root, entry);
        if entry == filename {
            handler(&child);
            continue;
        }
        if exec.read_dir(Path::new(&child)).is_ok() {
            if PRUNE_DIRS.contains(&entry.as_str()) {
                continue;
            }
            if should_skip_directory(exec, &child, scan_root, visited) {
                continue;
            }
            find_files_matching(exec, &child, filename, scan_root, visited, handler);
        }
    }
}

// ---------------------------------------------------------------------------
// Unmanaged file scanning
// ---------------------------------------------------------------------------

/// Scan roots for unmanaged files per spec: /opt, /srv, /usr/local ONLY.
/// /var is NOT a scan root -- the spec's /var guidance is advisory for
/// the refine UI, not a scan-scope directive.
const UNMANAGED_SCAN_ROOTS: &[&str] = &["/opt", "/srv", "/usr/local"];

/// Determine the system install date (seconds since epoch).
///
/// Strategy: use the ctime of `/etc/machine-id` (created at OS install).
/// Fallback: query RPM install time of the `filesystem` package
/// (a baseos package present on every RHEL system).
fn detect_system_install_date(exec: &dyn Executor) -> u64 {
    // Try /etc/machine-id ctime first.
    let result = exec.run("stat", &["-c", "%Z", "/etc/machine-id"]);
    if result.exit_code == 0
        && let Ok(ts) = result.stdout.trim().parse::<u64>()
    {
        return ts;
    }
    // Fallback: RPM install time of `filesystem` package.
    let result = exec.run("rpm", &["-q", "--qf", "%{INSTALLTIME}", "filesystem"]);
    if result.exit_code == 0
        && let Ok(ts) = result.stdout.trim().parse::<u64>()
    {
        return ts;
    }
    0 // Unknown -- all files will be marked as not mutable
}

/// Parse /proc/mounts and return a map of mount_point -> is_rw.
fn parse_mount_rw_flags(exec: &dyn Executor) -> HashMap<String, bool> {
    let mut mounts = HashMap::new();
    let result = exec.run("cat", &["/proc/mounts"]);
    if result.exit_code != 0 {
        return mounts;
    }
    for line in result.stdout.lines() {
        // Format: device mount_point fs_type options ...
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 {
            let mount_point = parts[1].to_string();
            let options = parts[3];
            let is_rw = options.split(',').any(|opt| opt == "rw");
            mounts.insert(mount_point, is_rw);
        }
    }
    mounts
}

/// Check if a file path is on a writable mount by finding the longest
/// mount point that contains it on a path boundary, so `/srv/data-old`
/// never selects a `/srv/data` mount.
fn is_on_writable_mount(path: &str, mounts: &HashMap<String, bool>) -> bool {
    mounts
        .iter()
        .filter(|(mount_point, _)| path_is_within(path, mount_point))
        .max_by_key(|(mount_point, _)| mount_point.trim_end_matches('/').len())
        .is_some_and(|(_, is_rw)| *is_rw)
}

/// Collect all WorkingDirectory= values from systemd unit files.
fn collect_service_working_dirs(exec: &dyn Executor) -> Vec<String> {
    let mut dirs = Vec::new();
    for unit_dir in &["/etc/systemd/system", "/usr/lib/systemd/system"] {
        let result = exec.run("grep", &["-rh", "WorkingDirectory=", unit_dir]);
        if result.exit_code == 0 {
            for line in result.stdout.lines() {
                let value = line
                    .trim()
                    .strip_prefix("WorkingDirectory=")
                    .unwrap_or("")
                    .trim();
                if !value.is_empty() && value.starts_with('/') {
                    dirs.push(value.to_string());
                }
            }
        }
    }
    dirs
}

/// Check if a file path is any service's WorkingDirectory or lies under one.
fn is_under_service_workdir(path: &str, workdirs: &[String]) -> bool {
    workdirs.iter().any(|wd| path_is_within(path, wd))
}

/// Classify a file's type by reading its magic bytes / shebang.
fn classify_unmanaged_file_type(exec: &dyn Executor, path: &str) -> FileType {
    let result = exec.run("file", &["-b", path]);
    if result.exit_code == 0 {
        let output = result.stdout.to_lowercase();
        if output.contains("elf") {
            FileType::ElfBinary
        } else if output.contains("java archive") || path.ends_with(".jar") {
            FileType::Jar
        } else if output.contains("script") || output.contains("text executable") {
            FileType::Script
        } else if output.contains("symbolic link") {
            FileType::Symlink
        } else if path.ends_with(".conf")
            || path.ends_with(".cfg")
            || path.ends_with(".ini")
            || path.ends_with(".yaml")
            || path.ends_with(".yml")
            || path.ends_with(".toml")
            || path.ends_with(".json")
        {
            FileType::Config
        } else {
            FileType::DataFile
        }
    } else {
        FileType::Other
    }
}

/// Get metadata for a file via stat command.
/// Returns (size, last_modified). Owner, group and mode are recorded in
/// the ownership section, not here.
fn get_file_metadata(exec: &dyn Executor, path: &str) -> (u64, u64) {
    // stat -c '%s %Y' <path>
    let result = exec.run("stat", &["-c", "%s %Y", path]);
    if result.exit_code == 0 {
        let parts: Vec<&str> = result.stdout.split_whitespace().collect();
        if parts.len() >= 2 {
            let size = parts[0].parse().unwrap_or(0);
            let mtime = parts[1].parse().unwrap_or(0);
            return (size, mtime);
        }
    }
    (0, 0)
}

/// Whether RPM owns the entry `name` the unmanaged walk reached at
/// `child`, in a directory whose identity is `dir`.
///
/// Matches as `rpm -qf` does: by the recorded path, or by the directory's
/// identity, so the directory may be spelled through a symlink either way
/// round or reached through a bind mount ([`OwnedPaths`]). The entry's own
/// name is never resolved, so a link someone made to a packaged file is
/// not itself owned.
fn rpm_owns_unmanaged_entry(
    owned: &OwnedPaths<'_>,
    dir: Option<DirIdentity>,
    child: &str,
    name: &str,
) -> bool {
    owned.contains_entry(child, dir, name)
}

/// Scan for unmanaged files not claimed by RPM or Tier 1 language packages.
///
/// Exclusion layers (applied in order):
/// 1. `exclude_paths` user-specified filters
/// 2. RPM-owned paths, from the one RPM file list query the /usr walk
///    also uses (not RpmState.owned_paths, which is /etc-only)
/// 3. Tier 1 language environment paths (no double-counting with Plan 1)
///
/// Also performs the /usr walk with RPM-dump diff and ancestor collapse
/// to populate `usr_entries`.
///
/// Each regular file is screened through the machine-state read gate
/// before it is stat'ed, typed or hashed
/// ([`ScreenedExecutor::screen_payload`]): an alias or hard link of a
/// withheld member's file, a keytab, and a file holding a PEM private-key
/// block anywhere in its bytes are recorded in `withheld`, never in `items`, so no Containerfile names a
/// payload the export does not carry and no bundle copies a credential.
///
/// Every item, and every directory the walk enters, is recorded in
/// `ownership` with `lstat`; a withheld entry is not, since it never ships.
///
/// When the RPM file list cannot be read, both walks are skipped and a
/// warning for each is pushed to `warnings`, rather than reporting every
/// RPM-installed file under the scan roots and `/usr` as unmanaged.
pub fn scan_unmanaged_files(
    exec: &ScreenedExecutor<'_>,
    ownership: &OwnershipRecorder,
    language_env_paths: &[String],
    exclude_paths: &[String],
    warnings: &mut Vec<Warning>,
) -> UnmanagedFileSection {
    let mut items = Vec::new();
    let mut withheld = Vec::new();
    let mut total_size: u64 = 0;

    // Pre-compute derived signal inputs once.
    let install_date = detect_system_install_date(exec);
    let mounts = parse_mount_rw_flags(exec);
    let service_workdirs = collect_service_working_dirs(exec);

    // One RPM file list for both walks. Without it every RPM-installed
    // file would read as unmanaged, so each walk is skipped instead. A
    // per-file `rpm -qf` cannot stand in: it fails the same way for a
    // file no package owns and for an rpmdb it cannot open.
    let rpm_owned = crate::rpm_ownership::try_build_rpm_owned_set(exec);

    if let Some(rpm_owned) = &rpm_owned {
        let root_names: Vec<String> = UNMANAGED_SCAN_ROOTS
            .iter()
            .map(|root| root.to_string())
            .collect();
        let owned = OwnedPaths::new(exec, rpm_owned, &resolve_roots(exec, &root_names));
        for root in UNMANAGED_SCAN_ROOTS {
            walk_for_unmanaged(
                exec,
                ownership,
                root,
                &owned,
                language_env_paths,
                exclude_paths,
                install_date,
                &mounts,
                &service_workdirs,
                &mut items,
                &mut withheld,
                &mut total_size,
            );
        }
    } else {
        warnings.push(Warning {
            inspector: "unmanaged_files".to_string(),
            message: TIER2_WALK_SKIPPED_NO_OWNERSHIP_WARNING.to_string(),
            ..Default::default()
        });
    }

    // /usr walk: diff /usr against the RPM file list and collapse to
    // shallowest unowned ancestors. It honors the same user and Tier 1
    // exclusions as the walk above.
    let usr_entries = match &rpm_owned {
        Some(rpm_owned) => {
            walk_usr_for_unmanaged(exec, rpm_owned, exclude_paths, language_env_paths)
        }
        None => {
            warnings.push(Warning {
                inspector: "unmanaged_files".to_string(),
                message: USR_WALK_SKIPPED_NO_OWNERSHIP_WARNING.to_string(),
                ..Default::default()
            });
            Vec::new()
        }
    };

    let total_count = items.len();
    UnmanagedFileSection {
        items,
        usr_entries,
        total_size,
        total_count,
        withheld,
    }
}

/// Return whether `path` is `prefix` itself or lies under `prefix/`.
///
/// Both unmanaged walks match `exclude_paths` and `language_env_paths`
/// with this, so an entry such as `/opt/app` hides `/opt/app/bin/x` but
/// not the sibling `/opt/app-data`. The writable-mount and service
/// working directory provenance checks and the ostree `/var` filter use
/// it for the same reason. A trailing slash on `prefix` is ignored, since
/// shell completion spells directories that way. An empty or `/` prefix
/// matches every absolute path, but no relative one; the ostree filter
/// compares stored relative paths against relative entries.
fn path_is_within(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[allow(clippy::too_many_arguments)]
fn walk_for_unmanaged(
    exec: &ScreenedExecutor<'_>,
    ownership: &OwnershipRecorder,
    dir: &str,
    owned: &OwnedPaths<'_>,
    language_env_paths: &[String],
    exclude_paths: &[String],
    install_date: u64,
    mounts: &HashMap<String, bool>,
    service_workdirs: &[String],
    items: &mut Vec<UnmanagedFile>,
    withheld: &mut Vec<WithheldUnmanagedEntry>,
    total_size: &mut u64,
) {
    let entries = match exec.read_dir(Path::new(dir)) {
        Ok(e) => e,
        Err(_) => return,
    };
    // Entered: a scan root such as `/srv` as well as each subdirectory.
    // The carried roots `/opt` and `/usr/local` are the base image's and
    // are never recorded.
    ownership.record_unmanaged_directory(exec, dir);
    // Identified once per directory, for the ownership check below.
    let dir_id = dir_identity(exec, Path::new(dir));

    for entry in &entries {
        let child = format!("{}/{}", dir, entry);

        // Security: check for symlinks BEFORE following. Directory symlinks
        // could escape scan roots (e.g., /opt/app/leak -> /etc/shadow).
        // File symlinks are recorded as Symlink type but not followed.
        let is_symlink = exec.run("test", &["-L", &child]).exit_code == 0;

        if is_symlink {
            // Layer 1: User-specified exclusions (path containment).
            if exclude_paths.iter().any(|ep| path_is_within(&child, ep)) {
                continue;
            }

            // Layer 2: RPM-owned path exclusion.
            if rpm_owns_unmanaged_entry(owned, dir_id, &child, entry) {
                continue;
            }

            // Layer 3: Tier 1 language environment exclusion.
            if language_env_paths
                .iter()
                .any(|lp| path_is_within(&child, lp))
            {
                continue;
            }

            // Record the link's own target, as `readlink` gives it, so the
            // export recreates the link the host has. `readlink -f` would
            // record the end of the chain instead, and lose an
            // intermediate link the host relies on. Never followed here.
            let link_target = exec.read_link(Path::new(&child)).unwrap_or_default();

            // Use lstat metadata (symlink itself, not target).
            let (size, last_modified) = get_file_metadata(exec, &child);

            let mutable = install_date > 0 && last_modified > install_date;
            let writable_mount = is_on_writable_mount(&child, mounts);
            let service_working_dir = is_under_service_workdir(&child, service_workdirs);

            ownership.record_unmanaged(exec, &child);
            *total_size += size;
            items.push(UnmanagedFile {
                path: child,
                size,
                file_type: FileType::Symlink,
                provenance: ProvenanceSignals {
                    file_type: FileType::Symlink,
                    last_modified,
                    mutable,
                    writable_mount,
                    service_working_dir,
                },
                disposition: Disposition::included(),
                under_var: false,
                link_target,
                ..Default::default()
            });
            continue;
        }

        // Check if this is a directory (safe now -- symlinks already handled).
        if exec.read_dir(Path::new(&child)).is_ok() {
            if PRUNE_DIRS.contains(&entry.as_str()) {
                continue;
            }
            // Short-circuit excluded subtrees before recursion.
            if exclude_paths.iter().any(|ep| path_is_within(&child, ep)) {
                continue;
            }
            // Short-circuit Tier 1 language environment subtrees before recursion.
            if language_env_paths
                .iter()
                .any(|lp| path_is_within(&child, lp))
            {
                continue;
            }
            walk_for_unmanaged(
                exec,
                ownership,
                &child,
                owned,
                language_env_paths,
                exclude_paths,
                install_date,
                mounts,
                service_workdirs,
                items,
                withheld,
                total_size,
            );
            continue;
        }

        // Layer 1: User-specified exclusions (path containment).
        if exclude_paths.iter().any(|ep| path_is_within(&child, ep)) {
            continue;
        }

        // Layer 2: RPM-owned path exclusion.
        if rpm_owns_unmanaged_entry(owned, dir_id, &child, entry) {
            continue;
        }

        // Layer 3: Tier 1 language environment exclusion.
        if language_env_paths
            .iter()
            .any(|lp| path_is_within(&child, lp))
        {
            continue;
        }

        // The machine-state read gate, before the stat, the type check and
        // the hash: an alias or hard link of a withheld member, and a
        // keytab or a file holding a PEM private key at any path, is
        // recorded as withheld. A file the check cannot read stays an item; the
        // bundler checks it again and fails the scan if it still cannot.
        if let Ok(Screened::Withheld(member)) = exec.screen_payload(&child) {
            let meta = exec.file_metadata(Path::new(&child)).ok();
            withheld.push(WithheldUnmanagedEntry {
                path: child,
                member,
                mode: meta.map(|m| m.permissions()),
                size: meta.map(|m| m.size),
                aggregate: None,
            });
            continue;
        }

        // Get file metadata via stat.
        let (size, last_modified) = get_file_metadata(exec, &child);

        let file_type = classify_unmanaged_file_type(exec, &child);

        // Compute derived provenance signals.
        let mutable = install_date > 0 && last_modified > install_date;
        let writable_mount = is_on_writable_mount(&child, mounts);
        let service_working_dir = is_under_service_workdir(&child, service_workdirs);

        ownership.record_unmanaged(exec, &child);
        *total_size += size;
        items.push(UnmanagedFile {
            path: child,
            size,
            file_type: file_type.clone(),
            provenance: ProvenanceSignals {
                file_type,
                last_modified,
                mutable,
                writable_mount,
                service_working_dir,
            },
            disposition: Disposition::included(),
            under_var: false, // Not possible -- /var is not a scan root
            // No digest here: the host's file is not yet redacted. The
            // bundler records the digest of the copy it ships.
            ..Default::default()
        });
    }
}

// ---------------------------------------------------------------------------
// /usr walk with RPM-dump diff and ancestor collapse
// ---------------------------------------------------------------------------

/// Directories to prune during /usr walk. These are RPM-managed metadata
/// directories that generate large volumes of noise without actionable
/// migration findings.
const USR_PRUNE_DIRS: &[&str] = &[
    "/usr/share/doc/",
    "/usr/share/man/",
    "/usr/share/locale/",
    "/usr/share/info/",
    "/usr/share/licenses/",
    "/usr/share/icons/",
    "/usr/share/pixmaps/",
    "/usr/share/fonts/",
    "/usr/share/mime/",
    "/usr/share/zoneinfo/",
    "/usr/lib/.build-id/",
];

/// The directory the /usr walk starts at.
const USR_DIR: &str = "/usr";

/// The /usr directory, as a prefix, for deciding which Tier 2 scan roots
/// the /usr walk would otherwise reach.
const USR_PREFIX: &str = "/usr/";

/// File patterns to prune from /usr walk results (caches, compiled bytecode).
const USR_PRUNE_FILE_PATTERNS: &[&str] = &[
    ".pyc",
    "__pycache__",
    ".cache",
    ".fontconfig",
    "fonts.cache",
    "ld.so.cache",
];

/// Check if a file path matches any prune pattern.
fn is_pruned_file(path: &str) -> bool {
    USR_PRUNE_FILE_PATTERNS
        .iter()
        .any(|pat| path.ends_with(pat) || path.contains(pat))
}

/// Walk /usr through `exec` and diff against the RPM-owned set to find
/// unmanaged files, then collapse them to their shallowest unowned ancestor.
///
/// Key rules:
/// - Every listing and stat goes through `exec`, as the Tier 2 walk's do,
///   so the walk sees the host the executor presents, and a test mock
///   never sends it to the test machine's own /usr.
/// - Entries are classified with `lstat` and links are never followed:
///   check the symlink's own path against the RPM set, NOT the resolved
///   target. A symlink at `/usr/bin/custom-link` pointing to RPM-owned
///   `/usr/bin/bash` is still unmanaged if the symlink path itself is not
///   RPM-owned.
/// - Prune directories are skipped before they are listed.
/// - Every `UNMANAGED_SCAN_ROOTS` entry under /usr (today `/usr/local`) is
///   pruned: the Tier 2 walk owns it, and reporting it here too would give
///   the same file two COPY lines and two independent toggles.
/// - `exclude_paths` and `language_env_paths` are honored with the same
///   path-containment match (`path_is_within`) the Tier 2 walk uses.
/// - A directory that cannot be listed is skipped, and an entry that
///   cannot be stat'ed counts as a file of size 0.
fn walk_usr_for_unmanaged(
    exec: &dyn Executor,
    rpm_owned: &HashSet<String>,
    exclude_paths: &[String],
    language_env_paths: &[String],
) -> Vec<UnmanagedUsrEntry> {
    let tier2_roots_under_usr: Vec<&str> = UNMANAGED_SCAN_ROOTS
        .iter()
        .copied()
        .filter(|root| root.starts_with(USR_PREFIX))
        .collect();
    let pruned = |path: &str| {
        let noise = USR_PRUNE_DIRS.iter().any(|p| path.starts_with(p));
        let tier2 = tier2_roots_under_usr
            .iter()
            .any(|root| path_is_within(path, root));
        let excluded = exclude_paths.iter().any(|ep| path_is_within(path, ep));
        let language_env = language_env_paths.iter().any(|lp| path_is_within(path, lp));
        noise || tier2 || excluded || language_env
    };

    let mut unmanaged: Vec<(String, u64)> = Vec::new();
    if !pruned(USR_DIR) {
        walk_usr_dir(exec, USR_DIR, &pruned, rpm_owned, &mut unmanaged);
    }
    collapse_to_ancestors(&unmanaged, rpm_owned, &|path| {
        classify_usr_file_type(exec, path)
    })
}

/// Collect every file below `dir` that `rpm_owned` does not hold, with its
/// size, skipping each path `pruned` names (`walk_usr_for_unmanaged`).
fn walk_usr_dir(
    exec: &dyn Executor,
    dir: &str,
    pruned: &dyn Fn(&str) -> bool,
    rpm_owned: &HashSet<String>,
    unmanaged: &mut Vec<(String, u64)>,
) {
    let Ok(entries) = exec.read_dir(Path::new(dir)) else {
        return;
    };
    for entry in entries {
        let path = format!("{dir}/{entry}");
        if pruned(&path) {
            continue;
        }
        let meta = exec.symlink_metadata(Path::new(&path)).ok();
        if meta.is_some_and(|m| m.is_directory()) {
            walk_usr_dir(exec, &path, pruned, rpm_owned, unmanaged);
            continue;
        }
        if is_pruned_file(&path) {
            continue;
        }
        // Check ONLY the symlink's own path, not resolved target
        if !rpm_owned.contains(&path) {
            unmanaged.push((path, meta.map_or(0, |m| m.size)));
        }
    }
}

/// Collapse a list of unmanaged file paths to their shallowest unowned
/// ancestor directories. Files whose parent is RPM-owned are reported
/// individually, typed by `classify`; files under a shared unowned
/// ancestor are grouped.
fn collapse_to_ancestors(
    unmanaged_files: &[(String, u64)],
    rpm_owned: &HashSet<String>,
    classify: &dyn Fn(&str) -> FileType,
) -> Vec<UnmanagedUsrEntry> {
    let mut dir_groups: BTreeMap<String, (Vec<String>, u64)> = BTreeMap::new();

    for (file_path, size) in unmanaged_files {
        let ancestor = find_shallowest_unowned_ancestor(file_path, rpm_owned);
        let entry = dir_groups
            .entry(ancestor)
            .or_insert_with(|| (Vec::new(), 0));
        entry.0.push(file_path.clone());
        entry.1 += size;
    }

    dir_groups
        .into_iter()
        .map(|(ancestor, (children, total_size))| {
            let file_type = if children.len() == 1 && children[0] == ancestor {
                // Single file directly under an RPM-owned parent
                classify(&children[0])
            } else {
                // Directory grouping
                FileType::Other
            };

            UnmanagedUsrEntry {
                path: ancestor,
                file_count: children.len() as u32,
                total_size_bytes: total_size,
                file_type,
                disposition: Disposition::included(),
            }
        })
        .collect()
}

/// Type a single unmanaged /usr file from the file itself: `lstat`, then,
/// for a regular file only, its magic number ([`Executor::file_magic`],
/// at most eight bytes, none of which leave the executor). Only the
/// single-file entries left after the collapse are typed, so this costs
/// a stat and a short read per reported file, not per walked file.
///
/// A link is typed as a link and never followed. The magic read opens
/// only the file `lstat` saw ([`FinalLink::Seen`]): a link or another
/// file put at the path between the two is refused unread and the entry
/// is `Other`, so nothing outside /usr is ever read through it. A JAR
/// is a zip archive, which no magic number here tells from any other
/// zip, so its name is the only signal for it. A file that cannot be
/// stat'ed or read, and anything not a regular file or link, is `Other`.
fn classify_usr_file_type(exec: &dyn Executor, path: &str) -> FileType {
    let path = Path::new(path);
    let Ok(meta) = exec.symlink_metadata(path) else {
        return FileType::Other;
    };
    if meta.is_symlink() {
        return FileType::Symlink;
    }
    if !meta.is_regular() {
        return FileType::Other;
    }
    match exec.file_magic(path, FinalLink::seen(&meta)) {
        Ok(FileMagic::Elf) => FileType::ElfBinary,
        Ok(FileMagic::Shebang) => FileType::Script,
        Ok(FileMagic::ArArchive | FileMagic::Other)
            if path.extension().is_some_and(|ext| ext == "jar") =>
        {
            FileType::Jar
        }
        Ok(FileMagic::ArArchive | FileMagic::Other) => FileType::DataFile,
        Err(_) => FileType::Other,
    }
}

/// Walk up from a file path to find the shallowest directory component
/// that is NOT in the RPM-owned set. This is the ancestor that should
/// be reported as unmanaged.
///
/// Example: given `/usr/lib64/myapp/libfoo.so` where `/usr/lib64` is
/// RPM-owned but `/usr/lib64/myapp` is not, returns `/usr/lib64/myapp`.
///
/// If all ancestors up to root are RPM-owned, returns the file path
/// itself (it's a single unmanaged file under an owned directory).
fn find_shallowest_unowned_ancestor(file_path: &str, rpm_owned: &HashSet<String>) -> String {
    let parts: Vec<&str> = file_path.split('/').collect();
    // Start from depth 3 to skip: ["", "usr", "<top-dir>"]
    // /usr is always RPM-owned, so checking it is pointless and would
    // cause every unmanaged file to collapse to "/usr".
    for i in 3..parts.len() {
        let dir = parts[..i].join("/");
        if dir.is_empty() {
            continue;
        }
        if !rpm_owned.contains(&dir) {
            return dir;
        }
    }
    file_path.to_string()
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::mock::MockExecutor;
    use inspectah_core::traits::executor::ExecResult;
    use inspectah_core::traits::inspector::{InspectionContext, Inspector, RpmState};
    use inspectah_core::traits::progress::{NullProgress, VecProgress};
    use inspectah_core::types::os::OsRelease;
    use inspectah_core::types::system::SourceSystem;

    fn test_os_release() -> OsRelease {
        OsRelease {
            id: "rhel".to_string(),
            version_id: "9.4".to_string(),
            ..Default::default()
        }
    }

    fn test_source_system() -> SourceSystem {
        SourceSystem::PackageBased {
            os_release: test_os_release(),
        }
    }

    fn empty_rpm_state() -> RpmState {
        RpmState::default()
    }

    fn readelf_go_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/readelf-sections-go.txt")
    }

    fn readelf_rust_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/readelf-sections-rust.txt")
    }

    fn readelf_c_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/readelf-sections-c.txt")
    }

    fn readelf_dynamic_linked_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/readelf-dynamic-linked.txt")
    }

    fn readelf_dynamic_static_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/readelf-dynamic-static.txt")
    }

    fn strings_version_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/strings-version.txt")
    }

    fn pip_list_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/pip-list-output.txt")
    }

    fn package_lock_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/package-lock.json")
    }

    fn gemfile_lock_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/gemfile.lock")
    }

    fn env_file_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/env-file.txt")
    }

    fn git_config_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/git-config")
    }

    fn pyvenv_cfg_fixture() -> &'static str {
        include_str!("../../../../testdata/fixtures/nonrpm/pyvenv.cfg")
    }

    // ---- Test 1: test_classify_binary_go ----

    #[test]
    fn test_classify_binary_go() {
        let exec = MockExecutor::new()
            .with_command(
                "readelf -S /opt/app/myapp",
                ExecResult {
                    stdout: readelf_go_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "readelf -d /opt/app/myapp",
                ExecResult {
                    stdout: readelf_dynamic_static_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let bc = classify_binary(&exec, "/opt/app/myapp").unwrap();
        assert_eq!(bc.lang, "go");
        assert!(bc.is_static, "Go binary should be static");
        assert!(bc.shared_libs.is_empty());
    }

    // ---- Test 2: test_classify_binary_rust ----

    #[test]
    fn test_classify_binary_rust() {
        let exec = MockExecutor::new()
            .with_command(
                "readelf -S /opt/app/myapp",
                ExecResult {
                    stdout: readelf_rust_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "readelf -d /opt/app/myapp",
                ExecResult {
                    stdout: readelf_dynamic_linked_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let bc = classify_binary(&exec, "/opt/app/myapp").unwrap();
        assert_eq!(bc.lang, "rust");
        assert!(
            !bc.is_static,
            "Rust binary with NEEDED entries should be dynamic"
        );
        assert!(
            bc.shared_libs.contains(&"libc.so.6".to_string()),
            "shared_libs should contain libc.so.6, got: {:?}",
            bc.shared_libs
        );
    }

    // ---- Test 3: test_classify_binary_c_dynamic ----

    #[test]
    fn test_classify_binary_c_dynamic() {
        let exec = MockExecutor::new()
            .with_command(
                "readelf -S /opt/app/myapp",
                ExecResult {
                    stdout: readelf_c_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "readelf -d /opt/app/myapp",
                ExecResult {
                    stdout: readelf_dynamic_linked_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let bc = classify_binary(&exec, "/opt/app/myapp").unwrap();
        assert_eq!(bc.lang, "c/c++");
        assert!(
            !bc.is_static,
            "C binary with NEEDED entries should be dynamic"
        );
        assert!(!bc.shared_libs.is_empty());
    }

    // ---- Test 4: test_classify_binary_c_static ----

    #[test]
    fn test_classify_binary_c_static() {
        let exec = MockExecutor::new()
            .with_command(
                "readelf -S /opt/app/myapp",
                ExecResult {
                    stdout: readelf_c_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "readelf -d /opt/app/myapp",
                ExecResult {
                    stdout: readelf_dynamic_static_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let bc = classify_binary(&exec, "/opt/app/myapp").unwrap();
        assert_eq!(bc.lang, "c/c++");
        assert!(
            bc.is_static,
            "C binary with no dynamic section should be static"
        );
        assert!(bc.shared_libs.is_empty());
    }

    // ---- Test 5: test_classify_binary_readelf_unavailable ----

    #[test]
    fn test_classify_binary_readelf_unavailable() {
        let exec = MockExecutor::new().with_command(
            "readelf -S /opt/app/myapp",
            ExecResult {
                exit_code: 127,
                stderr: "command not found: readelf".to_string(),
                ..Default::default()
            },
        );

        let bc = classify_binary(&exec, "/opt/app/myapp");
        assert!(bc.is_none(), "should return None when readelf fails");
    }

    // ---- ELF magic gate ----

    fn ok(stdout: &str) -> ExecResult {
        ExecResult {
            stdout: stdout.to_string(),
            exit_code: 0,
            ..Default::default()
        }
    }

    /// The first bytes of a 64-bit little-endian ELF file.
    const ELF_HEAD: &[u8] = b"\x7fELF\x02\x01\x01\x00rest of the binary";

    /// Only files whose first four bytes are the ELF magic number cost a
    /// `readelf` or `file` spawn. Text files, files shorter than four
    /// bytes, unreadable files and FIFOs are skipped quietly, and what the
    /// ELF files classify as is unchanged: a readelf hit, and a damaged
    /// ELF file that only `file` recognizes.
    #[test]
    fn elf_walk_spawns_only_for_files_with_the_elf_magic() {
        let exec = MockExecutor::new()
            .with_dir(
                "/opt/app",
                vec![
                    "myapp",
                    "broken",
                    "tool.py",
                    "COPYING",
                    "messages.mo",
                    "ab",
                    "empty",
                    "secret",
                    "fifo",
                ],
            )
            .with_file_bytes("/opt/app/myapp", ELF_HEAD)
            .with_file_bytes("/opt/app/broken", ELF_HEAD)
            .with_file("/opt/app/tool.py", "#!/usr/bin/python3\nprint(1)\n")
            .with_file("/opt/app/COPYING", "MIT License\n")
            .with_file_bytes("/opt/app/messages.mo", b"\xde\x12\x04\x95\x00\x00")
            .with_file_bytes("/opt/app/ab", b"\x7fE")
            .with_file_bytes("/opt/app/empty", b"")
            .with_file_error("/opt/app/secret", std::io::ErrorKind::PermissionDenied)
            .with_special_file("/opt/app/fifo")
            .with_command("readelf -S /opt/app/myapp", ok(readelf_go_fixture()))
            .with_command(
                "readelf -d /opt/app/myapp",
                ok(readelf_dynamic_static_fixture()),
            )
            .with_command("strings /opt/app/myapp", ok("version=1.2.3\n"))
            .with_command(
                "file -b /opt/app/broken",
                ok("ELF 64-bit LSB executable, x86-64\n"),
            )
            .with_command("strings /opt/app/broken", ok(""));
        let mut section = NonRpmSoftwareSection {
            items: Vec::new(),
            env_files: Vec::new(),
        };

        scan_dirs(
            &exec,
            &mut section,
            &HashSet::new(),
            true,
            &["/opt/app".to_string()],
        );

        let spawned: Vec<String> = exec
            .command_log()
            .into_iter()
            .filter(|c| c.starts_with("readelf") || c.starts_with("file"))
            .collect();
        assert_eq!(
            spawned,
            vec![
                "readelf -S /opt/app/broken",
                "file -b /opt/app/broken",
                "readelf -S /opt/app/myapp",
                "readelf -d /opt/app/myapp",
            ],
        );
        let found: Vec<(&str, &str, &str, &str)> = section
            .items
            .iter()
            .map(|i| {
                (
                    i.path.as_str(),
                    i.method.as_str(),
                    i.confidence.as_str(),
                    i.version.as_str(),
                )
            })
            .collect();
        assert_eq!(
            found,
            vec![
                ("opt/app/broken", "file scan", "low", ""),
                ("opt/app/myapp", "readelf (go)", "high", "1.2.3"),
            ],
        );
        assert!(section.items[1].r#static);
    }

    /// A static library is an `ar` archive of ELF objects, which `readelf`
    /// reads: the gate lets its magic number through, so the library keeps
    /// its row, and a text file beside it still spawns nothing.
    #[test]
    fn elf_walk_classifies_a_static_library() {
        let exec = MockExecutor::new()
            .with_dir("/opt/vendor", vec!["lib"])
            .with_dir("/opt/vendor/lib", vec!["libvendor.a", "README"])
            .with_file_bytes("/opt/vendor/lib/libvendor.a", b"!<arch>\n/               0")
            .with_file("/opt/vendor/lib/README", "Vendor SDK\n")
            .with_command(
                "readelf -S /opt/vendor/lib/libvendor.a",
                ok(readelf_c_fixture()),
            );
        let mut section = NonRpmSoftwareSection {
            items: Vec::new(),
            env_files: Vec::new(),
        };

        scan_dirs(
            &exec,
            &mut section,
            &HashSet::new(),
            true,
            &["/opt/vendor".to_string()],
        );

        let found: Vec<(&str, &str)> = section
            .items
            .iter()
            .map(|i| (i.path.as_str(), i.method.as_str()))
            .collect();
        assert_eq!(
            found,
            vec![("opt/vendor/lib/libvendor.a", "readelf (c/c++)")]
        );
        assert!(
            !exec.command_log().iter().any(|c| c.contains("README")),
            "{:?}",
            exec.command_log()
        );
    }

    /// A link to an ELF file is classified as before, under the link's
    /// path; a dangling link spawns nothing.
    #[test]
    fn elf_walk_follows_a_link_to_an_elf_file() {
        let exec = MockExecutor::new()
            .with_dir("/opt/app", vec!["current", "gone"])
            .with_dir("/opt/real", vec![])
            .with_file_bytes("/opt/real/myapp", ELF_HEAD)
            .with_link("/opt/app/current", "/opt/real/myapp")
            .with_dangling_link("/opt/app/gone", "/opt/real/missing")
            .with_command("readelf -S /opt/app/current", ok(readelf_c_fixture()))
            .with_command(
                "readelf -d /opt/app/current",
                ok(readelf_dynamic_linked_fixture()),
            );
        let mut section = NonRpmSoftwareSection {
            items: Vec::new(),
            env_files: Vec::new(),
        };

        scan_dirs(
            &exec,
            &mut section,
            &HashSet::new(),
            true,
            &["/opt/app".to_string()],
        );

        let paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, vec!["opt/app/current"]);
        assert_eq!(section.items[0].method, "readelf (c/c++)");
        assert!(
            !exec
                .command_log()
                .iter()
                .any(|c| c.contains("/opt/app/gone")),
            "{:?}",
            exec.command_log()
        );
    }

    // ---- RPM ownership in the ELF walk ----

    /// The `MockExecutor` key of the owned-set query, built from the
    /// constant the collector uses.
    fn owned_set_command_key() -> String {
        format!(
            "rpm --query --all --qf {}",
            crate::rpm_ownership::OWNED_PATHS_QUERY_FORMAT
        )
    }

    /// A host with `readelf`, whose scan roots hold an RPM-installed agent
    /// under `/opt/vendor` (also reachable through the `/opt/app/current`
    /// directory link), an unowned ELF file, and a link to the RPM-owned
    /// system interpreter, as a venv's `bin/python3` is.
    fn elf_ownership_mock(owned_query: ExecResult) -> MockExecutor {
        MockExecutor::new()
            .with_command("readelf --version", ok("GNU readelf version 2.40\n"))
            .with_command("file --version", ok("file-5.39\n"))
            .with_command(&owned_set_command_key(), owned_query)
            .with_dir("/opt", vec!["app", "probe", "vendor"])
            .with_dir("/opt/app", vec!["current"])
            .with_dir("/opt/app/current", vec!["agent"])
            .with_link("/opt/app/current", "/opt/vendor/bin")
            .with_dir("/opt/vendor", vec!["bin"])
            .with_dir("/opt/vendor/bin", vec!["agent"])
            .with_file_bytes("/opt/vendor/bin/agent", ELF_HEAD)
            .with_dir("/opt/probe", vec!["bin"])
            .with_dir("/opt/probe/bin", vec!["tool", "python3"])
            .with_file_bytes("/opt/probe/bin/tool", ELF_HEAD)
            .with_link("/opt/probe/bin/python3", "/usr/bin/python3.9")
            .with_file_bytes("/usr/bin/python3.9", ELF_HEAD)
            .with_command("readelf -S /opt/probe/bin/tool", ok(readelf_c_fixture()))
            .with_command(
                "readelf -d /opt/probe/bin/tool",
                ok(readelf_dynamic_linked_fixture()),
            )
    }

    fn inspect_elf_ownership(exec: &MockExecutor) -> InspectorOutput {
        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        NonRpmInspector::with_roots(vec!["/opt".to_string()])
            .inspect(&ctx, &NullProgress)
            .expect("the inspector completes")
    }

    fn item_paths(output: &InspectorOutput) -> Vec<String> {
        match &output.section {
            SectionData::NonRpmSoftware(section) => {
                section.items.iter().map(|i| i.path.clone()).collect()
            }
            other => panic!("expected NonRpmSoftware, got {other:?}"),
        }
    }

    /// Whether the scan touched `path`: opened it, or named it in any
    /// command (`readelf`, `file` or `strings`).
    fn touched(exec: &MockExecutor, path: &str) -> bool {
        exec.was_read(path) || exec.command_log().iter().any(|c| c.contains(path))
    }

    /// An RPM-owned ELF file is neither reported nor opened, by the path
    /// RPM recorded or through a directory link to it, and a link to an
    /// RPM-owned file is skipped too. The unowned ELF file beside them is
    /// still classified.
    #[test]
    fn elf_walk_skips_rpm_owned_files_without_reading_them() {
        let exec = elf_ownership_mock(ok("0 /opt/vendor\n0 /opt/vendor/bin\n\
             0 /opt/vendor/bin/agent\n0 /usr/bin/python3.9\n"));

        let output = inspect_elf_ownership(&exec);

        assert_eq!(item_paths(&output), vec!["opt/probe/bin/tool"]);
        for path in [
            "/opt/vendor/bin/agent",
            "/opt/app/current/agent",
            "/opt/probe/bin/python3",
            "/usr/bin/python3.9",
        ] {
            assert!(
                !touched(&exec, path),
                "{path} was read or named in a command: {:?} {:?}",
                exec.read_log(),
                exec.command_log()
            );
        }
        assert!(touched(&exec, "/opt/probe/bin/tool"));
        assert!(
            !output
                .warnings
                .iter()
                .any(|w| w.message == ELF_SCAN_SKIPPED_NO_OWNERSHIP_WARNING)
        );
    }

    /// With the RPM file list unreadable, the walk does not run: nothing
    /// is reported as non-RPM on a guess, nothing is opened, and a warning
    /// says the scan was skipped. Unreadable covers a failed query and one
    /// that exits 0 with no output, as `rpm` does with its database missing.
    #[test]
    fn elf_walk_is_skipped_with_a_warning_when_rpm_ownership_is_unavailable() {
        let failed = ExecResult {
            exit_code: 1,
            stderr: "error: rpmdb open failed\n".to_string(),
            ..Default::default()
        };
        for owned_query in [failed, ok("")] {
            let exec = elf_ownership_mock(owned_query);

            let output = inspect_elf_ownership(&exec);

            assert!(item_paths(&output).is_empty(), "{:?}", item_paths(&output));
            for path in ["/opt/vendor/bin/agent", "/opt/probe/bin/tool"] {
                assert!(!touched(&exec, path), "{path} was touched");
            }
            assert!(
                output
                    .warnings
                    .iter()
                    .any(|w| w.message == ELF_SCAN_SKIPPED_NO_OWNERSHIP_WARNING),
                "{:?}",
                output.warnings
            );
        }
    }

    /// A venv's `lib64` is a link to its `lib`: the tree is walked once,
    /// so each ELF file under it is one item, under the same name
    /// whichever name the directory listing gives first.
    #[test]
    fn elf_walk_reports_a_venv_tree_once_through_its_lib64_link() {
        for entries in [vec!["lib", "lib64"], vec!["lib64", "lib"]] {
            let so = "python3.9/site-packages/ext.cpython-39-aarch64-linux-gnu.so";
            let exec = MockExecutor::new()
                .with_dir("/opt/venv", entries.clone())
                .with_dir("/opt/venv/lib", vec!["python3.9"])
                .with_dir("/opt/venv/lib64", vec!["python3.9"])
                .with_link("/opt/venv/lib64", "lib")
                .with_dir("/opt/venv/lib/python3.9", vec!["site-packages"])
                .with_dir("/opt/venv/lib64/python3.9", vec!["site-packages"])
                .with_dir(
                    "/opt/venv/lib/python3.9/site-packages",
                    vec!["ext.cpython-39-aarch64-linux-gnu.so"],
                )
                .with_dir(
                    "/opt/venv/lib64/python3.9/site-packages",
                    vec!["ext.cpython-39-aarch64-linux-gnu.so"],
                )
                .with_file_bytes(&format!("/opt/venv/lib/{so}"), ELF_HEAD)
                .with_command_prefix("readelf -S /opt/venv/", ok(readelf_c_fixture()));
            let mut section = NonRpmSoftwareSection::default();

            scan_dirs(
                &exec,
                &mut section,
                &HashSet::new(),
                false,
                &["/opt/venv".to_string()],
            );

            let paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
            assert_eq!(paths, vec![format!("opt/venv/lib/{so}")], "{entries:?}");
        }
    }

    /// `/opt` is a link to `/srv/opt`, as on a host that moved `/opt` to a
    /// bigger partition, and both are scan roots. An RPM-owned file there
    /// is not opened through either spelling, whichever one RPM recorded,
    /// and the unowned file beside it is reported once, under `/opt`.
    #[test]
    fn elf_walk_skips_an_rpm_owned_file_under_a_root_linked_into_another_root() {
        for owned in ["/opt/edr/agent", "/srv/opt/edr/agent"] {
            let exec = MockExecutor::new()
                .with_link("/opt", "/srv/opt")
                .with_dir("/opt", vec!["edr"])
                .with_dir("/opt/edr", vec!["agent", "tool"])
                .with_dir("/srv", vec!["opt"])
                .with_dir("/srv/opt", vec!["edr"])
                .with_dir("/srv/opt/edr", vec!["agent", "tool"])
                .with_file_bytes("/srv/opt/edr/agent", ELF_HEAD)
                .with_file_bytes("/srv/opt/edr/tool", ELF_HEAD)
                .with_command_prefix("readelf -S /", ok(readelf_c_fixture()));
            let mut section = NonRpmSoftwareSection::default();

            scan_dirs(
                &exec,
                &mut section,
                &HashSet::from([owned.to_string()]),
                false,
                &["/opt".to_string(), "/srv".to_string()],
            );

            let paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
            assert_eq!(paths, vec!["opt/edr/tool"], "RPM records {owned}");
            for path in ["/opt/edr/agent", "/srv/opt/edr/agent"] {
                assert!(
                    !touched(&exec, path),
                    "RPM records {owned}, and {path} was read or named in a command: \
                     {:?} {:?}",
                    exec.read_log(),
                    exec.command_log()
                );
            }
        }
    }

    /// `/opt/edr` is a link to `/srv/edr`, a vendor tree moved between
    /// two scan roots. The `/opt` walk refuses the escaping link and the
    /// `/srv` walk reaches the agent as `/srv/edr/agent`; it is not opened
    /// through either spelling, whichever one RPM recorded and in either
    /// root order, and the unowned file beside it is still reported.
    #[test]
    fn elf_walk_skips_an_rpm_owned_file_under_a_directory_linked_into_another_root() {
        let roots = ["/opt".to_string(), "/srv".to_string()];
        for owned in ["/opt/edr/agent", "/srv/edr/agent"] {
            for order in [roots.clone(), [roots[1].clone(), roots[0].clone()]] {
                let exec = MockExecutor::new()
                    .with_link("/opt/edr", "/srv/edr")
                    .with_dir("/opt", vec!["edr"])
                    .with_dir("/opt/edr", vec!["agent", "tool"])
                    .with_dir("/srv", vec!["edr"])
                    .with_dir("/srv/edr", vec!["agent", "tool"])
                    .with_file_bytes("/srv/edr/agent", ELF_HEAD)
                    .with_file_bytes("/srv/edr/tool", ELF_HEAD)
                    .with_command_prefix("readelf -S /", ok(readelf_c_fixture()));
                let mut section = NonRpmSoftwareSection::default();

                scan_dirs(
                    &exec,
                    &mut section,
                    &HashSet::from([owned.to_string()]),
                    false,
                    &order,
                );

                let paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
                assert_eq!(
                    paths,
                    vec!["srv/edr/tool"],
                    "RPM records {owned}, {order:?}"
                );
                for path in ["/opt/edr/agent", "/srv/edr/agent"] {
                    assert!(
                        !touched(&exec, path),
                        "RPM records {owned}, roots {order:?}, and {path} was read or \
                         named in a command: {:?} {:?}",
                        exec.read_log(),
                        exec.command_log()
                    );
                }
            }
        }
    }

    /// `/srv/edr` is bind-mounted at `/opt/edr`: one directory under two
    /// spellings, with no link to resolve. As `rpm -qf` does, ownership
    /// matches by the directory's device and inode, so the agent is not
    /// opened under either spelling, whichever one RPM recorded, and the
    /// unowned file beside it is still classified.
    #[test]
    fn elf_walk_skips_an_rpm_owned_file_under_a_bind_mounted_directory() {
        const BIND_MOUNT_ID: u64 = 2;
        let roots = ["/opt".to_string(), "/srv".to_string()];
        for owned in ["/opt/edr/agent", "/srv/edr/agent"] {
            let exec = MockExecutor::new()
                .with_dir("/opt", vec!["edr"])
                .with_dir("/opt/edr", vec!["agent", "tool"])
                .with_bind_mount("/opt/edr", "/srv/edr", BIND_MOUNT_ID)
                .with_file_bytes("/opt/edr/agent", ELF_HEAD)
                .with_file_bytes("/opt/edr/tool", ELF_HEAD)
                .with_dir("/srv", vec!["edr"])
                .with_dir("/srv/edr", vec!["agent", "tool"])
                .with_file_bytes("/srv/edr/agent", ELF_HEAD)
                .with_file_bytes("/srv/edr/tool", ELF_HEAD)
                .with_command_prefix("readelf -S /", ok(readelf_c_fixture()));
            let mut section = NonRpmSoftwareSection::default();

            scan_dirs(
                &exec,
                &mut section,
                &HashSet::from([owned.to_string()]),
                false,
                &roots,
            );

            let paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
            assert!(
                paths.contains(&"opt/edr/tool"),
                "RPM records {owned}: {paths:?}"
            );
            for path in ["/opt/edr/agent", "/srv/edr/agent"] {
                assert!(
                    !touched(&exec, path),
                    "RPM records {owned}, and {path} was read or named in a command: \
                     {:?} {:?}",
                    exec.read_log(),
                    exec.command_log()
                );
            }
        }
    }

    /// `/opt` is a link to `/srv` and RPM recorded the agent as
    /// `/opt/edr/agent`. Only `/srv` is walked, and the agent is not opened
    /// through either spelling in either root order; the unowned file
    /// beside it is still reported.
    #[test]
    fn elf_walk_skips_an_rpm_owned_file_recorded_under_a_root_linked_to_another() {
        let roots = default_scan_roots();
        let reversed: Vec<String> = roots.iter().rev().cloned().collect();
        for order in [roots, reversed] {
            let exec = MockExecutor::new()
                .with_link("/opt", "/srv")
                .with_dir("/srv", vec!["edr"])
                .with_dir("/srv/edr", vec!["agent", "tool"])
                .with_file_bytes("/srv/edr/agent", ELF_HEAD)
                .with_file_bytes("/srv/edr/tool", ELF_HEAD)
                .with_command_prefix("readelf -S /", ok(readelf_c_fixture()));
            let mut section = NonRpmSoftwareSection::default();

            scan_dirs(
                &exec,
                &mut section,
                &HashSet::from(["/opt/edr/agent".to_string()]),
                false,
                &order,
            );

            let paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
            assert_eq!(paths, vec!["srv/edr/tool"], "roots {order:?}");
            for path in ["/opt/edr/agent", "/srv/edr/agent"] {
                assert!(
                    !touched(&exec, path),
                    "roots {order:?}, and {path} was read or named in a command: {:?} {:?}",
                    exec.read_log(),
                    exec.command_log()
                );
            }
        }
    }

    /// `/opt/acme/current` is a link to `/opt/acme/1.2` and RPM
    /// recorded the agent through the link. The walk meets `1.2` first and
    /// reaches the agent by its real name; it is not opened.
    #[test]
    fn elf_walk_skips_an_rpm_owned_file_recorded_through_a_directory_link_in_the_root() {
        let exec = MockExecutor::new()
            .with_link("/opt/acme/current", "1.2")
            .with_dir("/opt", vec!["acme"])
            .with_dir("/opt/acme", vec!["1.2", "current"])
            .with_dir("/opt/acme/1.2", vec!["agent", "tool"])
            .with_dir("/opt/acme/current", vec!["agent", "tool"])
            .with_file_bytes("/opt/acme/1.2/agent", ELF_HEAD)
            .with_file_bytes("/opt/acme/1.2/tool", ELF_HEAD)
            .with_command_prefix("readelf -S /", ok(readelf_c_fixture()));
        let mut section = NonRpmSoftwareSection::default();

        scan_dirs(
            &exec,
            &mut section,
            &HashSet::from(["/opt/acme/current/agent".to_string()]),
            false,
            &["/opt".to_string()],
        );

        let paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, vec!["opt/acme/1.2/tool"]);
        for path in ["/opt/acme/1.2/agent", "/opt/acme/current/agent"] {
            assert!(
                !touched(&exec, path),
                "{path} was read or named in a command: {:?} {:?}",
                exec.read_log(),
                exec.command_log()
            );
        }
    }

    /// Two roots naming one directory are walked once, under one spelling
    /// that does not depend on argument order: the root that is not a link
    /// when there is one, else the lexically smallest. Files directly
    /// beneath the root and inside a subdirectory are each reported once.
    #[test]
    fn elf_walk_keeps_one_spelling_for_roots_naming_one_directory() {
        let roots = ["/data/a".to_string(), "/data/b".to_string()];
        // (links, directory holding the files)
        let cases: [(&[(&str, &str)], &str); 2] = [
            (&[("/data/b", "/data/a")], "/data/a"),
            (&[("/data/a", "/data/c"), ("/data/b", "/data/c")], "/data/c"),
        ];
        for (links, real) in cases {
            for order in [roots.clone(), [roots[1].clone(), roots[0].clone()]] {
                let mut exec = MockExecutor::new()
                    .with_file_bytes(&format!("{real}/top"), ELF_HEAD)
                    .with_file_bytes(&format!("{real}/bin/tool"), ELF_HEAD)
                    .with_command_prefix("readelf -S /", ok(readelf_c_fixture()));
                for root in &roots {
                    exec = exec
                        .with_dir(root, vec!["bin", "top"])
                        .with_dir(&format!("{root}/bin"), vec!["tool"]);
                }
                for (link, target) in links {
                    exec = exec.with_link(link, target);
                }
                let mut section = NonRpmSoftwareSection::default();

                scan_dirs(&exec, &mut section, &HashSet::new(), false, &order);

                let mut paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
                paths.sort_unstable();
                assert_eq!(
                    paths,
                    vec!["data/a/bin/tool", "data/a/top"],
                    "links {links:?}, roots {order:?}"
                );
            }
        }
    }

    /// A link back to the scan root does not walk the root a second time.
    #[test]
    fn elf_walk_does_not_rewalk_the_root_through_a_link_to_it() {
        let exec = MockExecutor::new()
            .with_dir("/opt/app", vec!["self", "tool"])
            .with_dir("/opt/app/self", vec!["self", "tool"])
            .with_link("/opt/app/self", "/opt/app")
            .with_file_bytes("/opt/app/tool", ELF_HEAD)
            .with_command_prefix("readelf -S /opt/app/", ok(readelf_c_fixture()));
        let mut section = NonRpmSoftwareSection::default();

        scan_dirs(
            &exec,
            &mut section,
            &HashSet::new(),
            false,
            &["/opt/app".to_string()],
        );

        let paths: Vec<&str> = section.items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, vec!["opt/app/tool"]);
    }

    // ---- Test 6: test_strings_version_extraction ----

    #[test]
    fn test_strings_version_extraction() {
        let version = extract_version_from_text(strings_version_fixture());
        assert_eq!(
            version, "1.2.3",
            "should extract version from 'version=1.2.3'"
        );
    }

    // ---- Test 7: test_strings_version_go_pattern ----

    #[test]
    fn test_strings_version_go_pattern() {
        let text = "go1.21.5\nother stuff\n";
        let version = extract_version_from_text(text);
        assert_eq!(version, "1.21.5", "should extract Go version");
    }

    // ---- Test 8: test_strings_version_no_match ----

    #[test]
    fn test_strings_version_no_match() {
        let text = "no version info here\njust random text\n";
        let version = extract_version_from_text(text);
        assert!(version.is_empty(), "should return empty when no match");
    }

    // ---- Test 9: test_scan_pip_venv ----

    #[test]
    fn test_scan_pip_venv() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["pyvenv.cfg", "lib"])
            .with_file("/opt/myapp/pyvenv.cfg", pyvenv_cfg_fixture())
            .with_dir("/opt/myapp/lib", vec!["python3.9"])
            .with_dir("/opt/myapp/lib/python3.9", vec!["site-packages"])
            .with_dir(
                "/opt/myapp/lib/python3.9/site-packages",
                vec!["flask-2.3.3.dist-info", "requests-2.31.0.dist-info"],
            )
            .with_command(
                "pip list --path /opt/myapp/lib/python3.9/site-packages --format json",
                ExecResult {
                    stdout: pip_list_fixture().to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();

        // Scan venvs under /opt.
        let venvs = find_venvs(&exec, "/opt");
        assert_eq!(venvs.len(), 1, "should find one venv");
        assert!(!venvs[0].system_site_packages);

        let packages = scan_venv_packages(&exec, &venvs[0].path);
        assert!(!packages.is_empty(), "should list venv packages");
        assert!(
            packages.iter().any(|p| p.name == "flask"),
            "should find flask package"
        );

        scan_python_venvs(
            &exec,
            &mut section,
            &mut warnings,
            None,
            &default_scan_roots(),
        );
        assert_eq!(section.items.len(), 1);
        assert_eq!(section.items[0].method, "python venv");
    }

    // ---- Test 10: test_scan_pip_dist_info ----

    #[test]
    fn test_scan_pip_dist_info() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["venv"])
            .with_dir("/opt/venv", vec!["pyvenv.cfg", "lib"])
            .with_file(
                "/opt/venv/pyvenv.cfg",
                "home = /usr/bin\nversion = 3.9.18\n",
            )
            .with_dir("/opt/venv/lib", vec!["python3.9"])
            .with_dir("/opt/venv/lib/python3.9", vec!["site-packages"])
            .with_dir(
                "/opt/venv/lib/python3.9/site-packages",
                vec!["flask-2.3.3.dist-info", "requests-2.31.0.dist-info"],
            )
            // pip list fails.
            .with_command(
                "pip list --path /opt/venv/lib/python3.9/site-packages --format json",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let packages = scan_dist_info(&exec, "/opt/venv");
        assert_eq!(packages.len(), 2, "should find 2 dist-info packages");
        assert!(
            packages
                .iter()
                .any(|p| p.name == "flask" && p.version == "2.3.3")
        );
        assert!(
            packages
                .iter()
                .any(|p| p.name == "requests" && p.version == "2.31.0")
        );
    }

    // ---- Test 10b: test_pip_rpm_path_ownership_filter ----

    /// System site-packages with an RPM-owned `requests` dist-info and a
    /// user-installed `flask` one.
    fn system_pip_mock() -> MockExecutor {
        MockExecutor::new()
            .with_dir("/usr/lib", vec!["python3.9"])
            .with_dir("/usr/lib/python3.9", vec!["site-packages"])
            .with_dir(
                "/usr/lib/python3.9/site-packages",
                vec!["requests-2.31.0.dist-info", "flask-2.3.3.dist-info"],
            )
    }

    #[test]
    fn test_pip_rpm_path_ownership_filter() {
        // `requests` dist-info is on the RPM file list, `flask` is not.
        let exec = system_pip_mock();
        let owned = owned_set(&[
            "/usr/lib/python3.9/site-packages",
            "/usr/lib/python3.9/site-packages/requests-2.31.0.dist-info",
        ]);

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        scan_pip_packages(&exec, &mut section, &mut warnings, false, Some(&owned));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            !exec.command_log().iter().any(|c| c.starts_with("rpm ")),
            "ownership comes from the owned set, not per-file rpm queries"
        );

        // Should produce one item (the site-packages) with only flask.
        assert_eq!(
            section.items.len(),
            1,
            "should produce one item for site-packages"
        );
        let item = &section.items[0];
        assert_eq!(
            item.packages.len(),
            1,
            "RPM-owned requests must be filtered out, only flask remains"
        );
        assert_eq!(item.packages[0].name, "flask");
        assert!(item.rpm_filtered, "must have rpm_filtered set");
    }

    // ---- Test 11: test_scan_npm_packages ----

    #[test]
    fn test_scan_npm_packages() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["package-lock.json", "package.json"])
            .with_file("/opt/myapp/package-lock.json", package_lock_fixture())
            .with_file(
                "/opt/myapp/package.json",
                r#"{"name": "myapp", "version": "1.0.0"}"#,
            )
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_packages(&exec, &mut section, false, &default_scan_roots());

        assert_eq!(
            section.items.len(),
            1,
            "should emit one item per project, not per package"
        );

        let item = &section.items[0];
        assert_eq!(item.path, "opt/myapp");
        assert_eq!(item.name, "myapp");
        assert_eq!(item.method, "npm lockfile");
        assert_eq!(item.confidence, "high");
        assert!(item.disposition.is_included());

        // Packages vec should contain the individual npm dependencies.
        assert_eq!(item.packages.len(), 2, "should have 2 packages in vec");
        assert!(
            item.packages
                .iter()
                .any(|p| p.name == "express" && p.version == "4.18.2"),
            "should find express package"
        );
        assert!(
            item.packages
                .iter()
                .any(|p| p.name == "lodash" && p.version == "4.17.21"),
            "should find lodash package"
        );

        // Manifest files should capture raw content.
        assert!(
            item.manifest_files.contains_key("package-lock.json"),
            "should capture package-lock.json"
        );
        assert!(
            item.manifest_files.contains_key("package.json"),
            "should capture package.json"
        );
    }

    // ---- Test 12: test_scan_gem_packages ----

    #[test]
    fn test_scan_gem_packages() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["Gemfile.lock", "Gemfile"])
            .with_file("/opt/myapp/Gemfile.lock", gemfile_lock_fixture())
            .with_file(
                "/opt/myapp/Gemfile",
                "source 'https://rubygems.org'\ngem 'sinatra'\n",
            )
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let mut section = NonRpmSoftwareSection::default();
        scan_gem_packages(&exec, &mut section, false, &default_scan_roots());

        assert_eq!(
            section.items.len(),
            1,
            "should emit one item per project, not per package"
        );

        let item = &section.items[0];
        assert_eq!(item.path, "opt/myapp");
        assert_eq!(item.name, "myapp");
        assert_eq!(item.method, "gem lockfile");
        assert_eq!(item.confidence, "high");
        assert!(item.disposition.is_included());

        // Packages vec should contain the individual gem dependencies.
        assert!(
            item.packages.len() >= 2,
            "should have at least 2 packages in vec, got {}",
            item.packages.len()
        );
        assert!(
            item.packages
                .iter()
                .any(|p| p.name == "rack" && p.version == "3.0.8"),
            "should find rack package"
        );
        assert!(
            item.packages
                .iter()
                .any(|p| p.name == "sinatra" && p.version == "3.1.0"),
            "should find sinatra package"
        );

        // Manifest files should capture raw content.
        assert!(
            item.manifest_files.contains_key("Gemfile.lock"),
            "should capture Gemfile.lock"
        );
        assert!(
            item.manifest_files.contains_key("Gemfile"),
            "should capture Gemfile"
        );
    }

    // ---- Test 13: test_collect_env_files ----

    #[test]
    fn test_collect_env_files() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec![".env"])
            .with_file("/opt/myapp/.env", env_file_fixture())
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let mut section = NonRpmSoftwareSection::default();
        let mut hints = Vec::new();
        collect_env_files(
            &exec,
            &mut section,
            &mut hints,
            &default_scan_roots(),
            &mut Vec::new(),
        );

        assert_eq!(section.env_files.len(), 1, "should collect one .env file");
        assert_eq!(section.env_files[0].path, "opt/myapp/.env");
        assert!(
            section.env_files[0].content.contains("DATABASE_URL"),
            "should preserve .env content"
        );
    }

    // ---- Test 14: test_collect_git_repos ----

    #[test]
    fn test_collect_git_repos() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec![".git", "src"])
            .with_dir("/opt/myapp/.git", vec!["config"])
            .with_file("/opt/myapp/.git/config", git_config_fixture())
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let mut section = NonRpmSoftwareSection::default();
        let mut hints = Vec::new();
        collect_git_repos(&exec, &mut section, &mut hints, &default_scan_roots());

        assert_eq!(section.items.len(), 1, "should find one git repo");
        assert_eq!(section.items[0].method, "git repo");
        assert_eq!(
            section.items[0].git_remote,
            "https://github.com/example/myapp.git"
        );
    }

    // ---- Test 15: test_env_file_redaction_surface ----

    #[test]
    fn test_env_file_redaction_surface() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["app"])
            .with_dir("/opt/app", vec![".env"])
            .with_file("/opt/app/.env", env_file_fixture())
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let mut section = NonRpmSoftwareSection::default();
        let mut hints = Vec::new();
        collect_env_files(
            &exec,
            &mut section,
            &mut hints,
            &default_scan_roots(),
            &mut Vec::new(),
        );

        assert!(!hints.is_empty(), "should flag .env content for redaction");
        assert!(
            hints.iter().any(|h| h.reason.contains("DATABASE_URL")),
            "should flag DATABASE_URL as potential secret, got: {:?}",
            hints.iter().map(|h| &h.reason).collect::<Vec<_>>()
        );
        assert!(
            hints.iter().any(|h| h.reason.contains("SECRET_KEY")),
            "should flag SECRET_KEY as potential secret"
        );
        assert!(
            hints.iter().any(|h| h.reason.contains("API_KEY")),
            "should flag API_KEY as potential secret"
        );
    }

    // ---- Test 16: test_git_remote_url_redaction ----

    #[test]
    fn test_git_remote_url_redaction() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["app"])
            .with_dir("/opt/app", vec![".git"])
            .with_dir("/opt/app/.git", vec!["config"])
            .with_file(
                "/opt/app/.git/config",
                "[remote \"origin\"]\n\turl = https://user:password@github.com/private/repo.git\n",
            )
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let mut section = NonRpmSoftwareSection::default();
        let mut hints = Vec::new();
        collect_git_repos(&exec, &mut section, &mut hints, &default_scan_roots());

        assert!(
            !hints.is_empty(),
            "should flag git remote URL with embedded credentials"
        );
        assert!(
            hints
                .iter()
                .any(|h| h.reason.contains("embedded credentials")),
            "hint should mention embedded credentials"
        );
    }

    // ---- Test 17: test_nonrpm_empty_system ----

    #[test]
    fn test_nonrpm_empty_system() {
        // No /opt, /srv, /usr/local — all return NotFound.
        let exec = MockExecutor::new()
            .with_command(
                "readelf --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "file --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = NonRpmInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed on empty system");
        if let SectionData::NonRpmSoftware(section) = &output.section {
            assert!(section.items.is_empty(), "should have no items");
            assert!(section.env_files.is_empty(), "should have no env files");
        } else {
            panic!("expected NonRpmSoftware section");
        }
    }

    // ---- Test 18: readelf missing completes with warning, not degraded ----

    #[test]
    fn test_nonrpm_no_readelf_completes_with_warning() {
        let exec = MockExecutor::new()
            .with_command(
                "readelf --version",
                ExecResult {
                    exit_code: 127,
                    stderr: "command not found".to_string(),
                    ..Default::default()
                },
            )
            // Provide env file so we get partial data (triggers Degraded, not empty Ok).
            .with_dir("/opt", vec!["app"])
            .with_dir("/opt/app", vec![".env"])
            .with_file("/opt/app/.env", "APP_NAME=test\n")
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = NonRpmInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        match result {
            Ok(output) => {
                assert!(
                    !output.warnings.is_empty(),
                    "should have warning about readelf"
                );
                assert!(
                    output
                        .warnings
                        .iter()
                        .any(|w| w.message.contains("readelf")),
                    "warning should mention readelf"
                );
            }
            other => panic!("expected Ok with warnings, got {other:?}"),
        }
    }

    // ---- Test 19: test_nonrpm_ostree_var_filtering ----

    #[test]
    fn test_nonrpm_ostree_var_filtering() {
        let mut section = NonRpmSoftwareSection {
            items: vec![
                NonRpmItem {
                    path: "opt/app/bin/myapp".to_string(),
                    name: "myapp".to_string(),
                    ..Default::default()
                },
                NonRpmItem {
                    path: "var/lib/ostree/deploy/config".to_string(),
                    name: "config".to_string(),
                    ..Default::default()
                },
                NonRpmItem {
                    path: "var/lib/rpm-ostree/something".to_string(),
                    name: "something".to_string(),
                    ..Default::default()
                },
                NonRpmItem {
                    path: "var/lib/flatpak/app".to_string(),
                    name: "app".to_string(),
                    ..Default::default()
                },
            ],
            env_files: Vec::new(),
        };

        filter_ostree_var_paths(&mut section);

        assert_eq!(section.items.len(), 1, "should filter ostree /var paths");
        assert_eq!(section.items[0].path, "opt/app/bin/myapp");
    }

    // ---- Test 20: test_nonrpm_deduplication ----

    #[test]
    fn test_nonrpm_deduplication() {
        let mut section = NonRpmSoftwareSection {
            items: vec![
                NonRpmItem {
                    path: "opt/app/bin/myapp".to_string(),
                    name: "myapp".to_string(),
                    confidence: "low".to_string(),
                    method: "file scan".to_string(),
                    ..Default::default()
                },
                NonRpmItem {
                    path: "opt/app/bin/myapp".to_string(),
                    name: "myapp".to_string(),
                    confidence: "high".to_string(),
                    method: "readelf (go)".to_string(),
                    lang: "go".to_string(),
                    ..Default::default()
                },
                NonRpmItem {
                    path: "opt/other/bin/tool".to_string(),
                    name: "tool".to_string(),
                    confidence: "medium".to_string(),
                    ..Default::default()
                },
            ],
            env_files: Vec::new(),
        };

        deduplicate_items(&mut section);

        assert_eq!(section.items.len(), 2, "should deduplicate same-path items");
        let myapp = section.items.iter().find(|i| i.name == "myapp").unwrap();
        assert_eq!(
            myapp.confidence, "high",
            "should keep highest-confidence entry"
        );
        assert_eq!(myapp.method, "readelf (go)");
    }

    // ---- Test 20b: cross-ecosystem dedup preserves distinct environments ----

    #[test]
    fn test_cross_ecosystem_dedup_preserves_distinct_envs() {
        let mut section = NonRpmSoftwareSection {
            items: vec![
                NonRpmItem {
                    path: "opt/myapp".to_string(),
                    name: "myapp".to_string(),
                    confidence: "high".to_string(),
                    method: METHOD_NPM_LOCKFILE.to_string(),
                    ..Default::default()
                },
                NonRpmItem {
                    path: "opt/myapp".to_string(),
                    name: "myapp".to_string(),
                    confidence: "high".to_string(),
                    method: METHOD_GEM_LOCKFILE.to_string(),
                    ..Default::default()
                },
            ],
            env_files: Vec::new(),
        };

        deduplicate_items(&mut section);

        assert_eq!(
            section.items.len(),
            2,
            "same-path npm + gem must produce two items after dedup"
        );
        assert!(
            section
                .items
                .iter()
                .any(|i| i.method == METHOD_NPM_LOCKFILE),
            "npm item must survive dedup"
        );
        assert!(
            section
                .items
                .iter()
                .any(|i| i.method == METHOD_GEM_LOCKFILE),
            "gem item must survive dedup"
        );
    }

    // ---- Test 21: test_nonrpm_emits_probe_events_all_empty ----

    #[test]
    fn test_nonrpm_emits_probe_events_all_empty() {
        // Empty system — all probes should emit Empty.
        let exec = MockExecutor::new()
            .with_command(
                "readelf --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "file --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = NonRpmInspector::new();
        let progress = VecProgress::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let _result = inspector.inspect(&ctx, &progress);

        let events = progress.events();
        let probe_starts: Vec<&ProbeId> = events
            .iter()
            .filter_map(|e| match e {
                ProgressEvent::ProbeStarted { probe, .. } => Some(probe),
                _ => None,
            })
            .collect();
        assert_eq!(probe_starts.len(), 7, "should emit 7 ProbeStarted events");
        assert_eq!(probe_starts[0], &ProbeId::ElfBinaries);
        assert_eq!(probe_starts[1], &ProbeId::PythonVenvs);
        assert_eq!(probe_starts[2], &ProbeId::PipPackages);
        assert_eq!(probe_starts[3], &ProbeId::NpmPackages);
        assert_eq!(probe_starts[4], &ProbeId::GemPackages);
        assert_eq!(probe_starts[5], &ProbeId::EnvFiles);
        assert_eq!(probe_starts[6], &ProbeId::GitRepos);

        let empties: Vec<_> = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    ProgressEvent::ProbeFinished {
                        outcome: ProbeOutcome::Empty,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(empties.len(), 7, "all 7 probes should finish with Empty");
    }

    // ---- Test 22: test_nonrpm_probe_found_has_count ----

    #[test]
    fn test_nonrpm_probe_found_has_count() {
        // System with a git repo — GitRepos probe should emit Found { count: 1 }.
        let exec = MockExecutor::new()
            .with_command(
                "readelf --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "file --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec![".git", "src"])
            .with_dir("/opt/myapp/.git", vec!["config"])
            .with_file("/opt/myapp/.git/config", git_config_fixture())
            .with_dir("/opt/myapp/src", vec![])
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = NonRpmInspector::new();
        let progress = VecProgress::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let _result = inspector.inspect(&ctx, &progress);

        let events = progress.events();

        // GitRepos probe should report Found with count 1.
        let git_finished: Vec<_> = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    ProgressEvent::ProbeFinished {
                        probe: ProbeId::GitRepos,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(
            git_finished.len(),
            1,
            "should have one GitRepos ProbeFinished"
        );
        match &git_finished[0] {
            ProgressEvent::ProbeFinished { outcome, .. } => {
                assert_eq!(
                    *outcome,
                    ProbeOutcome::Found { count: 1 },
                    "GitRepos should report Found with count 1"
                );
            }
            _ => unreachable!(),
        }

        // ELF binaries probe should still be Empty (no ELF files mocked).
        let elf_finished: Vec<_> = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    ProgressEvent::ProbeFinished {
                        probe: ProbeId::ElfBinaries,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(elf_finished.len(), 1);
        match &elf_finished[0] {
            ProgressEvent::ProbeFinished { outcome, .. } => {
                assert_eq!(
                    *outcome,
                    ProbeOutcome::Empty,
                    "ElfBinaries should be Empty when no ELF files exist"
                );
            }
            _ => unreachable!(),
        }
    }

    // ---- Test 23: collector items have include true ----

    #[test]
    fn test_collected_items_have_include_true() {
        // ELF binary via readelf should have include: true.
        let exec = MockExecutor::new()
            .with_command(
                "readelf --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "file --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec![".git", "src"])
            .with_dir("/opt/myapp/.git", vec!["config"])
            .with_file("/opt/myapp/.git/config", git_config_fixture())
            .with_dir("/opt/myapp/src", vec![])
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let inspector = NonRpmInspector::new();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(&exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };

        let result = inspector.inspect(&ctx, &NullProgress);
        let output = result.expect("should succeed");
        if let SectionData::NonRpmSoftware(section) = &output.section {
            assert!(!section.items.is_empty(), "should have at least one item");
            for item in &section.items {
                assert!(
                    item.disposition.is_included(),
                    "collected NonRpmItem '{}' should have include: true",
                    item.name
                );
            }
        } else {
            panic!("expected NonRpmSoftware section");
        }
    }

    // ---- Test 24: venv with requirements.txt captures manifest ----

    #[test]
    fn venv_with_requirements_txt_captures_manifest() {
        let requirements = "flask==2.3.3\nrequests==2.31.0\n";

        // Venv at /opt/myapp/appenv (non-pruned name), requirements.txt
        // in parent /opt/myapp — the typical project layout.
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["appenv", "requirements.txt"])
            .with_file("/opt/myapp/requirements.txt", requirements)
            .with_dir("/opt/myapp/appenv", vec!["pyvenv.cfg", "lib"])
            .with_file(
                "/opt/myapp/appenv/pyvenv.cfg",
                "home = /usr/bin\nversion = 3.9.18\n",
            )
            .with_dir("/opt/myapp/appenv/lib", vec!["python3.9"])
            .with_dir("/opt/myapp/appenv/lib/python3.9", vec!["site-packages"])
            .with_dir(
                "/opt/myapp/appenv/lib/python3.9/site-packages",
                vec!["flask-2.3.3.dist-info"],
            )
            .with_command(
                "pip list --path /opt/myapp/appenv/lib/python3.9/site-packages --format json",
                ExecResult {
                    stdout: r#"[{"name":"flask","version":"2.3.3"}]"#.to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        let rpm_state = empty_rpm_state();

        scan_python_venvs(
            &exec,
            &mut section,
            &mut warnings,
            Some(&rpm_state),
            &default_scan_roots(),
        );

        assert_eq!(section.items.len(), 1, "should find one venv");
        let item = &section.items[0];
        assert_eq!(
            item.manifest_files.get("requirements.txt"),
            Some(&requirements.to_string()),
            "should capture requirements.txt content"
        );
        assert_eq!(
            item.confidence, "high",
            "should be high with manifest + rpm"
        );
    }

    // ---- Test 25: venv without requirements.txt has empty manifests ----

    #[test]
    fn venv_without_requirements_txt_has_empty_manifests() {
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["pyvenv.cfg", "lib"])
            .with_file(
                "/opt/myapp/pyvenv.cfg",
                "home = /usr/bin\nversion = 3.9.18\n",
            )
            .with_dir("/opt/myapp/lib", vec!["python3.9"])
            .with_dir("/opt/myapp/lib/python3.9", vec!["site-packages"])
            .with_dir(
                "/opt/myapp/lib/python3.9/site-packages",
                vec!["flask-2.3.3.dist-info"],
            )
            .with_command(
                "pip list --path /opt/myapp/lib/python3.9/site-packages --format json",
                ExecResult {
                    stdout: r#"[{"name":"flask","version":"2.3.3"}]"#.to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_dir("/srv", vec![])
            .with_dir("/usr/local", vec![]);

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        let rpm_state = empty_rpm_state();

        scan_python_venvs(
            &exec,
            &mut section,
            &mut warnings,
            Some(&rpm_state),
            &default_scan_roots(),
        );

        assert_eq!(section.items.len(), 1, "should find one venv");
        let item = &section.items[0];
        assert!(
            item.manifest_files.is_empty(),
            "should have no manifest files"
        );
        assert_eq!(
            item.confidence, "medium",
            "should be medium without manifest"
        );
    }

    // ---- Bug 2a: venv directory named "venv" is no longer pruned ----

    #[test]
    fn venv_named_venv_is_detected() {
        // A venv at /opt/myapp/venv/ should be found now that "venv"
        // is removed from PRUNE_DIRS.
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["venv"])
            .with_dir("/opt/myapp/venv", vec!["pyvenv.cfg", "lib"])
            .with_file(
                "/opt/myapp/venv/pyvenv.cfg",
                "home = /usr/bin\nversion = 3.9.18\n",
            )
            .with_dir("/opt/myapp/venv/lib", vec!["python3.9"])
            .with_dir("/opt/myapp/venv/lib/python3.9", vec!["site-packages"])
            .with_dir("/opt/myapp/venv/lib/python3.9/site-packages", vec![])
            .with_command(
                "pip list --path /opt/myapp/venv/lib/python3.9/site-packages --format json",
                ExecResult {
                    stdout: "[]".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        let rpm_state = empty_rpm_state();

        scan_python_venvs(
            &exec,
            &mut section,
            &mut warnings,
            Some(&rpm_state),
            &default_scan_roots(),
        );

        assert_eq!(
            section.items.len(),
            1,
            "venv at /opt/myapp/venv/ should be detected"
        );
        assert_eq!(section.items[0].path, "opt/myapp/venv");
    }

    // ---- Bug 2b: npm package.json fallback ----

    #[test]
    fn npm_manifest_only_detected() {
        // Project with package.json but no lockfile.
        let pkg_json = r#"{"name":"myapp","dependencies":{"express":"^4.18.2"},"devDependencies":{"jest":"^29.0.0"}}"#;
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["package.json"])
            .with_file("/opt/myapp/package.json", pkg_json);

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_packages(&exec, &mut section, false, &default_scan_roots());

        assert_eq!(section.items.len(), 1, "should detect manifest-only npm");
        let item = &section.items[0];
        assert_eq!(item.method, "npm manifest");
        assert_eq!(item.confidence, "low");
        assert_eq!(item.packages.len(), 2, "should have express + jest");
        assert!(
            item.packages.iter().any(|p| p.name == "express"),
            "should include express"
        );
        assert!(
            item.packages.iter().any(|p| p.name == "jest"),
            "should include jest"
        );
    }

    #[test]
    fn npm_lockfile_takes_priority_over_manifest() {
        // Project with both lockfile and package.json — lockfile wins.
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["package-lock.json", "package.json"])
            .with_file("/opt/myapp/package-lock.json", package_lock_fixture())
            .with_file(
                "/opt/myapp/package.json",
                r#"{"dependencies":{"express":"^4.18.2"}}"#,
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_packages(&exec, &mut section, false, &default_scan_roots());

        assert_eq!(
            section.items.len(),
            1,
            "should produce exactly one item, not two"
        );
        assert_eq!(
            section.items[0].method, "npm lockfile",
            "lockfile method should be used when both exist"
        );
    }

    /// High confidence means both manifests were read, because the active
    /// render copies both and `npm ci` needs both. Every other combination
    /// comes out below high and renders commented.
    #[test]
    fn npm_high_confidence_requires_both_manifests() {
        const LOCK: &str = "/opt/myapp/package-lock.json";
        const JSON: &str = "/opt/myapp/package.json";
        /// Files listed in the project dir, the ones that can be read, and
        /// the method and confidence the collector must report.
        type Case<'a> = (&'a str, &'a [&'a str], &'a [&'a str], &'a str, &'a str);
        let cases: [Case; 5] = [
            (
                "both read",
                &["package-lock.json", "package.json"],
                &[LOCK, JSON],
                "npm lockfile",
                "high",
            ),
            (
                "lockfile only",
                &["package-lock.json"],
                &[LOCK],
                "npm lockfile",
                "medium",
            ),
            (
                "package.json only",
                &["package.json"],
                &[JSON],
                "npm manifest",
                "low",
            ),
            (
                "package.json read fails",
                &["package-lock.json", "package.json"],
                &[LOCK],
                "npm lockfile",
                "medium",
            ),
            (
                "lockfile read fails",
                &["package-lock.json", "package.json"],
                &[JSON],
                "npm lockfile",
                "medium",
            ),
        ];
        for (case, listed, readable, method, confidence) in cases {
            let mut exec = MockExecutor::new()
                .with_dir("/opt", vec!["myapp"])
                .with_dir("/opt/myapp", listed.to_vec());
            for path in readable {
                let content = if *path == LOCK {
                    package_lock_fixture().to_string()
                } else {
                    r#"{"name":"myapp","dependencies":{"express":"^4.18.2"}}"#.to_string()
                };
                exec = exec.with_file(path, &content);
            }
            // A listed file that cannot be read fails the way an unreadable
            // file on a host does, rather than by being absent.
            for name in listed {
                let path = format!("/opt/myapp/{name}");
                if !readable.contains(&path.as_str()) {
                    exec = exec.with_file_error(&path, std::io::ErrorKind::PermissionDenied);
                }
            }

            let mut section = NonRpmSoftwareSection::default();
            scan_npm_packages(&exec, &mut section, false, &default_scan_roots());

            assert_eq!(section.items.len(), 1, "{case}: one item");
            let item = &section.items[0];
            assert_eq!(item.method, method, "{case}: method");
            assert_eq!(item.confidence, confidence, "{case}: confidence");
            assert_eq!(
                item.confidence == "high",
                item.manifest_files.contains_key("package-lock.json")
                    && item.manifest_files.contains_key("package.json"),
                "{case}: high exactly when both manifests are held"
            );
        }
    }

    #[test]
    fn parse_package_json_extracts_deps() {
        let content = r#"{"dependencies":{"express":"^4.18.2","lodash":"~4.17.21"},"devDependencies":{"jest":"^29.0.0"}}"#;
        let packages = parse_package_json(content);
        assert_eq!(packages.len(), 3);
        assert!(packages.iter().any(|p| p.name == "express"));
        assert!(packages.iter().any(|p| p.name == "lodash"));
        assert!(packages.iter().any(|p| p.name == "jest"));
    }

    #[test]
    fn parse_package_json_no_deps() {
        let content = r#"{"name":"myapp","version":"1.0.0"}"#;
        let packages = parse_package_json(content);
        assert!(packages.is_empty());
    }

    // ---- Bug 2c: system gem detection ----

    #[test]
    fn system_gems_detected() {
        let exec = MockExecutor::new()
            .with_command(
                "gem --version",
                ExecResult {
                    stdout: "3.3.26\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "gem list --local --no-details",
                ExecResult {
                    stdout: "bundler (2.4.19)\nrake (13.1.0)\nrspec (3.12.0, 3.11.0)\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "gem environment gemdir",
                ExecResult {
                    stdout: "/usr/share/gems\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_dir("/usr/share/gems/specifications", vec![]);
        // bundler is RPM-owned, rake and rspec are not.
        let owned = owned_set(&[
            "/usr/share/gems/specifications",
            "/usr/share/gems/specifications/bundler-2.4.19.gemspec",
        ]);

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        scan_system_gems(&exec, &mut section, &mut warnings, Some(&owned));
        assert!(warnings.is_empty(), "{warnings:?}");

        assert_eq!(
            section.items.len(),
            1,
            "should produce one system-gems item"
        );
        let item = &section.items[0];
        assert_eq!(item.method, "gem system");
        assert_eq!(item.confidence, "medium", "RPM-filtered should be medium");
        assert!(item.rpm_filtered, "ownership was checked");
        // bundler filtered out (RPM-owned); rake and both rspec versions
        // remain.
        assert_eq!(
            item.packages.len(),
            3,
            "bundler should be filtered, leaving rake and rspec twice"
        );
        assert!(
            !item.packages.iter().any(|p| p.name == "bundler"),
            "bundler should be filtered out"
        );
        assert!(item.packages.iter().any(|p| p.name == "rake"));
        assert!(item.packages.iter().any(|p| p.name == "rspec"));
    }

    /// A default gem ships with Ruby: `gem list` prints its version as
    /// `default: x`, alone or beside installed versions. Before review,
    /// the probe kept `default: 2.4.19` as a version, which rendered as
    /// `gem install bundler:default: 2.4.19`, two gem names to RubyGems.
    /// A default version is never an install candidate, owned or not, and
    /// a line keeps every version that is not a default.
    #[test]
    fn system_gems_leave_out_default_gem_versions() {
        let exec = MockExecutor::new()
            .with_command("gem --version", ok("3.4.10\n"))
            .with_command(
                "gem list --local --no-details",
                ok("bundler (default: 2.4.19)\n\
                    psych (default: 5.0.1)\n\
                    json (2.6.3, default: 2.6.1)\n\
                    bigdecimal (default: 3.1.1, 3.0.0)\n\
                    rake (13.1.0)\n"),
            )
            .with_command("gem environment gemdir", ok("/usr/share/gems\n"))
            .with_dir("/usr/share/gems/specifications", vec![]);
        // bundler's default gemspec is RPM-owned, psych's is not; the
        // installed json copy is RPM-owned.
        let owned = owned_set(&[
            "/usr/share/gems/specifications",
            "/usr/share/gems/specifications/default/bundler-2.4.19.gemspec",
            "/usr/share/gems/specifications/json-2.6.3.gemspec",
        ]);

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        scan_system_gems(&exec, &mut section, &mut warnings, Some(&owned));
        assert!(warnings.is_empty(), "{warnings:?}");

        assert_eq!(section.items.len(), 1);
        let found: Vec<(&str, &str)> = section.items[0]
            .packages
            .iter()
            .map(|p| (p.name.as_str(), p.version.as_str()))
            .collect();
        assert_eq!(found, [("bigdecimal", "3.0.0"), ("rake", "13.1.0")]);
    }

    /// Two versions of a gem installed side by side are two installs:
    /// `gem list` prints `rspec (3.12.0, 3.11.0)`, and each version is
    /// recorded, each checked against its own gemspec. Before, only the
    /// first was kept, so the image's `gem install` lost the other.
    #[test]
    fn system_gems_record_every_installed_version() {
        let exec = MockExecutor::new()
            .with_command("gem --version", ok("3.4.10\n"))
            .with_command(
                "gem list --local --no-details",
                ok("rspec (3.12.0, 3.11.0)\n\
                    rake (13.1.0, 13.0.6, 12.3.3)\n\
                    json (2.7.1, default: 2.6.1)\n"),
            )
            .with_command("gem environment gemdir", ok("/usr/share/gems\n"))
            .with_dir("/usr/share/gems/specifications", vec![]);
        // rake 13.0.6 is RPM-owned; its siblings are not.
        let owned = owned_set(&[
            "/usr/share/gems/specifications",
            "/usr/share/gems/specifications/rake-13.0.6.gemspec",
        ]);

        let mut section = NonRpmSoftwareSection::default();
        scan_system_gems(&exec, &mut section, &mut Vec::new(), Some(&owned));

        assert_eq!(section.items.len(), 1);
        let found: Vec<(&str, &str)> = section.items[0]
            .packages
            .iter()
            .map(|p| (p.name.as_str(), p.version.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("rspec", "3.12.0"),
                ("rspec", "3.11.0"),
                ("rake", "13.1.0"),
                ("rake", "12.3.3"),
                ("json", "2.7.1"),
            ]
        );
    }

    #[test]
    fn system_gems_skipped_when_gem_unavailable() {
        let exec = MockExecutor::new().with_command(
            "gem --version",
            ExecResult {
                exit_code: 127,
                ..Default::default()
            },
        );

        let mut section = NonRpmSoftwareSection::default();
        scan_system_gems(
            &exec,
            &mut section,
            &mut Vec::new(),
            Some(&owned_set(&["/usr/bin/bash"])),
        );

        assert!(
            section.items.is_empty(),
            "should skip when gem is not available"
        );
    }

    #[test]
    fn system_gems_path_is_gemdir_not_synthetic() {
        // System gem scanner should use the actual gemdir path
        // so the unmanaged file exclusion layer works correctly.
        let exec = MockExecutor::new()
            .with_command(
                "gem --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "gem environment gemdir",
                ExecResult {
                    stdout: "/usr/local/share/gems\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "gem list --local --no-details",
                ExecResult {
                    stdout: "bundler (2.5.0)\nsinatra (4.0.0)\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_system_gems(
            &exec,
            &mut section,
            &mut Vec::new(),
            Some(&owned_set(&["/usr/bin/bash"])),
        );

        let gem_item = section
            .items
            .iter()
            .find(|i| i.method == "gem system")
            .expect("should find system gem item");
        assert_eq!(
            gem_item.path, "usr/local/share/gems",
            "path should be the actual gemdir (without leading /), not 'system-gems'"
        );
        assert_eq!(
            gem_item.name, "system-gems",
            "name should remain 'system-gems' for display"
        );
    }

    #[test]
    fn system_gems_path_strips_every_leading_slash() {
        // A doubled root must normalize the same way the other collectors
        // normalize it, or the renderer's `/{}` prefix produces `//...`.
        let exec = MockExecutor::new()
            .with_command(
                "gem --version",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "gem environment gemdir",
                ExecResult {
                    stdout: "//usr/local/share/gems\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "gem list --local --no-details",
                ExecResult {
                    stdout: "bundler (2.5.0)\n".into(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_system_gems(
            &exec,
            &mut section,
            &mut Vec::new(),
            Some(&owned_set(&["/usr/bin/bash"])),
        );

        let gem_item = section
            .items
            .iter()
            .find(|i| i.method == "gem system")
            .expect("should find system gem item");
        assert_eq!(
            gem_item.path, "usr/local/share/gems",
            "every leading slash must be stripped, not just the first"
        );
    }

    // ---- pip and gem probes: ownership from the RPM file list ----

    /// [`system_pip_mock`] plus system gems: `bundler` (RPM-installed on a
    /// real host) and `rake`, with `rpm_query` as the RPM file list
    /// query's result.
    fn pip_and_gem_mock(rpm_query: ExecResult) -> MockExecutor {
        let ok = |stdout: &str| ExecResult {
            stdout: stdout.into(),
            exit_code: 0,
            ..Default::default()
        };
        system_pip_mock()
            .with_command("gem --version", ok("3.3.26\n"))
            .with_command("gem environment gemdir", ok("/usr/share/gems\n"))
            .with_command(
                "gem list --local --no-details",
                ok("bundler (2.4.19)\nrake (13.1.0)\n"),
            )
            .with_dir(
                "/usr/share/gems/specifications",
                vec!["bundler-2.4.19.gemspec", "rake-13.1.0.gemspec"],
            )
            .with_command(
                &format!(
                    "rpm --query --all --qf {}",
                    crate::rpm_ownership::OWNED_PATHS_QUERY_FORMAT
                ),
                rpm_query,
            )
    }

    /// Run the whole inspector with no scan roots, so only the system pip
    /// and gem probes find anything.
    fn inspect_language_probes(exec: &MockExecutor) -> InspectorOutput {
        let rpm_state = empty_rpm_state();
        let source = test_source_system();
        let ctx = InspectionContext {
            source_system: &source,
            executor: &inspectah_core::machine_state::ScreenedExecutor::new(exec),
            rpm_state: Some(&rpm_state),
            baseline_data: &inspectah_core::test_support::test_base(),
            accounts: &inspectah_core::accounts::HostAccounts::empty(),
            ownership: &inspectah_core::ownership_recorder::OwnershipRecorder::new(),
        };
        NonRpmInspector::with_roots(Vec::new())
            .inspect(&ctx, &NullProgress)
            .expect("the inspector completes")
    }

    /// Package names of the items with `method`.
    fn package_names(output: &InspectorOutput, method: &str) -> Vec<String> {
        let SectionData::NonRpmSoftware(section) = &output.section else {
            panic!("expected NonRpmSoftware, got {:?}", output.section);
        };
        section
            .items
            .iter()
            .filter(|item| item.method == method)
            .flat_map(|item| item.packages.iter().map(|p| p.name.clone()))
            .collect()
    }

    fn warning_messages(output: &InspectorOutput) -> Vec<&str> {
        output.warnings.iter().map(|w| w.message.as_str()).collect()
    }

    #[test]
    fn pip_and_gem_probes_classify_nothing_without_the_rpm_file_list() {
        // A failed query, and one that succeeds with no file (a missing
        // rpmdb). Per-file `rpm -qf` answered "not owned" for every path
        // here too, so both read every RPM-installed package as installed
        // with pip or gem.
        let cases = [
            (
                "query fails",
                ExecResult {
                    stderr: "error: cannot open Packages database\n".into(),
                    exit_code: 1,
                    ..Default::default()
                },
            ),
            (
                "query lists nothing",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            ),
        ];
        for (case, rpm_query) in cases {
            let exec = pip_and_gem_mock(rpm_query);
            let output = inspect_language_probes(&exec);

            assert!(
                package_names(&output, METHOD_PIP_DIST_INFO).is_empty(),
                "{case}: no Python package may read as installed with pip"
            );
            assert!(
                package_names(&output, METHOD_GEM_SYSTEM).is_empty(),
                "{case}: no gem may read as installed with gem"
            );
            let messages = warning_messages(&output);
            assert!(
                messages.contains(&PIP_SCAN_SKIPPED_NO_OWNERSHIP_WARNING),
                "{case}: {messages:?}"
            );
            assert!(
                messages.contains(&GEM_SCAN_SKIPPED_NO_OWNERSHIP_WARNING),
                "{case}: {messages:?}"
            );
        }
    }

    #[test]
    fn pip_and_gem_probes_skip_only_what_the_rpm_file_list_owns() {
        let exec = pip_and_gem_mock(ExecResult {
            stdout: "0 /usr/lib/python3.9/site-packages/requests-2.31.0.dist-info\n\
                     0 /usr/share/gems/specifications/bundler-2.4.19.gemspec\n"
                .into(),
            exit_code: 0,
            ..Default::default()
        });
        let output = inspect_language_probes(&exec);

        assert_eq!(package_names(&output, METHOD_PIP_DIST_INFO), ["flask"]);
        assert_eq!(package_names(&output, METHOD_GEM_SYSTEM), ["rake"]);
        let messages = warning_messages(&output);
        assert!(
            !messages.contains(&PIP_SCAN_SKIPPED_NO_OWNERSHIP_WARNING)
                && !messages.contains(&GEM_SCAN_SKIPPED_NO_OWNERSHIP_WARNING),
            "{messages:?}"
        );
    }

    #[test]
    fn pip_probe_matches_a_dist_info_rpm_recorded_under_another_spelling() {
        // `/usr/lib64/python3.9` is a link to `/usr/lib/python3.9`, and RPM
        // recorded the dist-info under `/usr/lib`. `rpm -qf` matches the
        // `/usr/lib64` spelling by the directory's identity; so must the
        // owned set.
        let exec = MockExecutor::new()
            .with_dir("/usr/lib64", vec!["python3.9"])
            .with_link("/usr/lib64/python3.9", "/usr/lib/python3.9")
            .with_dir("/usr/lib/python3.9", vec!["site-packages"])
            .with_dir(
                "/usr/lib/python3.9/site-packages",
                vec!["requests-2.31.0.dist-info", "flask-2.3.3.dist-info"],
            )
            // The mock lists a directory only by the spelling registered.
            .with_dir(
                "/usr/lib64/python3.9/site-packages",
                vec!["requests-2.31.0.dist-info", "flask-2.3.3.dist-info"],
            );
        let owned = owned_set(&["/usr/lib/python3.9/site-packages/requests-2.31.0.dist-info"]);

        let mut section = NonRpmSoftwareSection::default();
        scan_pip_packages(&exec, &mut section, &mut Vec::new(), false, Some(&owned));

        let lib64: Vec<&str> = section
            .items
            .iter()
            .filter(|item| item.path == "usr/lib64/python3.9/site-packages")
            .flat_map(|item| item.packages.iter().map(|p| p.name.as_str()))
            .collect();
        assert_eq!(lib64, ["flask"]);
    }

    /// One site-packages directory reached as both `/usr/lib/python3.9`
    /// and `/usr/lib64/python3.9` (one a link to the other) holds each
    /// package once, so it is reported once, under its canonical path,
    /// whichever spelling the probe lists first. Before, it was reported
    /// under both spellings, every unowned package twice.
    #[test]
    fn pip_probe_reports_a_site_packages_reached_by_two_spellings_once() {
        const SP: &str = "python3.9/site-packages";
        const DIST_INFOS: [&str; 1] = ["flask-2.3.3.dist-info"];
        for (link, target) in [("/usr/lib64", "/usr/lib"), ("/usr/lib", "/usr/lib64")] {
            let exec = MockExecutor::new()
                .with_dir("/usr/lib", vec!["python3.9"])
                .with_dir("/usr/lib64", vec!["python3.9"])
                .with_link(&format!("{link}/python3.9"), &format!("{target}/python3.9"))
                .with_dir(&format!("{target}/python3.9"), vec!["site-packages"])
                // The mock lists a directory only by the spelling registered.
                .with_dir(&format!("/usr/lib/{SP}"), DIST_INFOS.to_vec())
                .with_dir(&format!("/usr/lib64/{SP}"), DIST_INFOS.to_vec());

            let mut section = NonRpmSoftwareSection::default();
            scan_pip_packages(
                &exec,
                &mut section,
                &mut Vec::new(),
                false,
                Some(&owned_set(&[])),
            );

            let found: Vec<(&str, Vec<&str>)> = section
                .items
                .iter()
                .map(|item| {
                    let names = item.packages.iter().map(|p| p.name.as_str()).collect();
                    (item.path.as_str(), names)
                })
                .collect();
            let canonical = format!("{}/{SP}", target.trim_start_matches('/'));
            assert_eq!(
                found,
                [(canonical.as_str(), vec!["flask"])],
                "{link} links to {target}"
            );
        }
    }

    /// RPM recorded the dist-info under one spelling of a directory the
    /// probe lists under another, in every combination: the link either
    /// way round between `/usr/lib/python3.9` and `/usr/lib64/python3.9`,
    /// with RPM recording either spelling, and a bind mount whose source
    /// the probe never lists. `rpm -qf` matches each by the directory's
    /// identity, so every listed spelling leaves `requests` out. Before,
    /// a recorded path was identified only when it lay below the listed
    /// directory's own spelling or its canonical one, so RPM recording
    /// the link's spelling, or the mount's source, went unmatched.
    #[test]
    fn pip_probe_matches_a_dist_info_under_every_spelling_of_its_directory() {
        const SP: &str = "python3.9/site-packages";
        const DIST_INFOS: [&str; 2] = ["requests-2.31.0.dist-info", "flask-2.3.3.dist-info"];
        let linked = |link: &str, target: &str| {
            MockExecutor::new()
                .with_dir("/usr/lib", vec!["python3.9"])
                .with_dir("/usr/lib64", vec!["python3.9"])
                .with_link(&format!("{link}/python3.9"), &format!("{target}/python3.9"))
                .with_dir(&format!("{target}/python3.9"), vec!["site-packages"])
                // The mock lists a directory only by the spelling registered.
                .with_dir(&format!("/usr/lib/{SP}"), DIST_INFOS.to_vec())
                .with_dir(&format!("/usr/lib64/{SP}"), DIST_INFOS.to_vec())
        };
        let cases = [
            (
                "lib64 links to lib, RPM records lib",
                linked("/usr/lib64", "/usr/lib"),
                "/usr/lib",
            ),
            (
                "lib64 links to lib, RPM records lib64",
                linked("/usr/lib64", "/usr/lib"),
                "/usr/lib64",
            ),
            (
                "lib links to lib64, RPM records lib64",
                linked("/usr/lib", "/usr/lib64"),
                "/usr/lib64",
            ),
            (
                "lib links to lib64, RPM records lib",
                linked("/usr/lib", "/usr/lib64"),
                "/usr/lib",
            ),
            (
                "site-packages bind-mounted from a directory never listed",
                MockExecutor::new()
                    .with_dir("/usr/lib", vec!["python3.9"])
                    .with_dir("/usr/lib/python3.9", vec!["site-packages"])
                    .with_dir(&format!("/usr/lib/{SP}"), DIST_INFOS.to_vec())
                    .with_bind_mount(&format!("/usr/lib/{SP}"), &format!("/opt/py/{SP}"), 2)
                    .with_dir(&format!("/opt/py/{SP}"), DIST_INFOS.to_vec()),
                "/opt/py",
            ),
        ];
        for (case, exec, recorded_under) in cases {
            let owned = owned_set(&[&format!("{recorded_under}/{SP}/requests-2.31.0.dist-info")]);

            let mut section = NonRpmSoftwareSection::default();
            scan_pip_packages(&exec, &mut section, &mut Vec::new(), false, Some(&owned));

            assert!(!section.items.is_empty(), "{case}: flask is reported");
            for item in &section.items {
                let names: Vec<&str> = item.packages.iter().map(|p| p.name.as_str()).collect();
                assert_eq!(names, ["flask"], "{case}: {}", item.path);
            }
        }
    }

    /// As for pip: RPM recorded the gemspec under one spelling of the gem
    /// directory and `gem environment gemdir` prints the other, the link
    /// pointing either way.
    #[test]
    fn gem_probe_matches_a_gemspec_under_every_spelling_of_its_directory() {
        const LINK: &str = "/usr/local/share/gems";
        const TARGET: &str = "/usr/share/gems";
        for (gemdir, recorded_under) in [(LINK, TARGET), (TARGET, LINK)] {
            let ok = |stdout: &str| ExecResult {
                stdout: stdout.into(),
                exit_code: 0,
                ..Default::default()
            };
            let specs = vec!["bundler-2.4.19.gemspec", "rake-13.1.0.gemspec"];
            let exec = MockExecutor::new()
                .with_command("gem --version", ok("3.3.26\n"))
                .with_command("gem environment gemdir", ok(&format!("{gemdir}\n")))
                .with_command(
                    "gem list --local --no-details",
                    ok("bundler (2.4.19)\nrake (13.1.0)\n"),
                )
                .with_link(LINK, TARGET)
                .with_dir(&format!("{TARGET}/specifications"), specs.clone())
                .with_dir(&format!("{LINK}/specifications"), specs);
            let owned = owned_set(&[&format!(
                "{recorded_under}/specifications/bundler-2.4.19.gemspec"
            )]);

            let mut section = NonRpmSoftwareSection::default();
            scan_system_gems(&exec, &mut section, &mut Vec::new(), Some(&owned));

            let names: Vec<&str> = section
                .items
                .iter()
                .flat_map(|item| item.packages.iter().map(|p| p.name.as_str()))
                .collect();
            assert_eq!(
                names,
                ["rake"],
                "gemdir {gemdir}, RPM records {recorded_under}"
            );
        }
    }

    // ---- /usr walk: ancestor collapse tests ----

    fn owned_set(paths: &[&str]) -> HashSet<String> {
        paths.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_collapse_direct_child_of_owned() {
        // /usr/bin is RPM-owned, /usr/bin/custom-tool is not.
        // The file itself is the shallowest unowned path.
        let rpm = owned_set(&["/usr/bin"]);
        let result = find_shallowest_unowned_ancestor("/usr/bin/custom-tool", &rpm);
        assert_eq!(result, "/usr/bin/custom-tool");
    }

    #[test]
    fn test_collapse_unowned_subdir() {
        // /usr/lib64 is RPM-owned, /usr/lib64/myapp is not.
        // File at /usr/lib64/myapp/libfoo.so should collapse to /usr/lib64/myapp.
        let rpm = owned_set(&["/usr/lib64"]);
        let result = find_shallowest_unowned_ancestor("/usr/lib64/myapp/libfoo.so", &rpm);
        assert_eq!(result, "/usr/lib64/myapp");
    }

    #[test]
    fn test_collapse_owned_intermediate() {
        // Both /usr/lib64 and /usr/lib64/myapp are RPM-owned,
        // but /usr/lib64/myapp/custom is not.
        let rpm = owned_set(&["/usr/lib64", "/usr/lib64/myapp"]);
        let result = find_shallowest_unowned_ancestor("/usr/lib64/myapp/custom/x.so", &rpm);
        assert_eq!(result, "/usr/lib64/myapp/custom");
    }

    #[test]
    fn test_symlink_own_path_only() {
        // /usr/bin/custom-link -> /usr/bin/bash
        // bash is RPM-owned, but custom-link is NOT.
        // Must report custom-link as unmanaged (check own path, not target).
        let rpm = owned_set(&["/usr/bin", "/usr/bin/bash"]);
        let normalized = "/usr/bin/custom-link";
        assert!(
            !rpm.contains(normalized),
            "symlink's own path should not be in RPM set"
        );
    }

    #[test]
    fn test_collapse_groups_siblings() {
        // Two files under the same unowned ancestor should collapse.
        let rpm = owned_set(&["/usr/lib64"]);
        let files = vec![
            ("/usr/lib64/myapp/libfoo.so".to_string(), 1024u64),
            ("/usr/lib64/myapp/libbar.so".to_string(), 2048u64),
        ];
        let result = collapse_to_ancestors(&files, &rpm, &|_| FileType::Script);
        assert_eq!(result.len(), 1, "siblings should collapse to one entry");
        assert_eq!(result[0].path, "/usr/lib64/myapp");
        assert_eq!(result[0].file_count, 2);
        assert_eq!(result[0].total_size_bytes, 3072);
        assert_eq!(result[0].file_type, FileType::Other); // directory grouping
    }

    #[test]
    fn test_collapse_single_file_gets_type() {
        // A single file under an RPM-owned parent takes the classifier's
        // type (`test_usr_walk_types_a_single_file_by_its_content_not_its_name`).
        let rpm = owned_set(&["/usr/bin"]);
        let files = vec![("/usr/bin/custom-tool".to_string(), 512u64)];
        let result = collapse_to_ancestors(&files, &rpm, &|_| FileType::ElfBinary);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].path, "/usr/bin/custom-tool");
        assert_eq!(result[0].file_count, 1);
        assert_eq!(result[0].total_size_bytes, 512);
        assert_eq!(result[0].file_type, FileType::ElfBinary);
        assert!(result[0].disposition.is_included());
    }

    // ---- /usr walk: prune tests ----

    #[test]
    fn test_prune_pyc() {
        assert!(is_pruned_file(
            "/usr/lib/python3.9/__pycache__/foo.cpython-39.pyc"
        ));
    }

    #[test]
    fn test_prune_font_cache() {
        assert!(is_pruned_file("/usr/share/fonts/.fontconfig"));
    }

    #[test]
    fn test_prune_ldcache() {
        assert!(is_pruned_file("/etc/ld.so.cache"));
    }

    #[test]
    fn test_prune_fonts_cache_file() {
        assert!(is_pruned_file("/usr/share/fonts/fonts.cache"));
    }

    #[test]
    fn test_prune_generic_cache() {
        assert!(is_pruned_file("/usr/lib/something/.cache"));
    }

    #[test]
    fn test_no_prune_real_file() {
        assert!(!is_pruned_file("/usr/bin/custom-tool"));
    }

    #[test]
    fn test_no_prune_lib() {
        assert!(!is_pruned_file("/usr/lib64/libcustom.so.1"));
    }

    #[test]
    fn test_no_prune_share_file() {
        assert!(!is_pruned_file("/usr/share/myapp/config.yaml"));
    }

    #[test]
    fn test_path_is_within() {
        let cases = [
            ("/opt/app", "/opt/app", true),
            ("/opt/app/bin/x", "/opt/app", true),
            ("/opt/app/bin/x", "/opt/app/", true),
            ("/opt/app", "/opt/app/", true),
            ("/opt/app-data", "/opt/app", false),
            ("/opt/app-data", "/opt/app/", false),
            ("/opt/app.conf", "/opt/app", false),
            ("/opt", "/opt/app", false),
            ("/opt/app", "/", true),
            ("/opt/app", "", true),
            ("/opt/app/bin/x", "/opt/app///", true),
            ("/opt/app-data", "/opt/app///", false),
            ("/opt/app/", "/opt/app", true),
            ("/opt/äpp", "/opt/ä", false),
            ("/opt/ä/x", "/opt/ä", true),
        ];
        for (path, prefix, expected) in cases {
            assert_eq!(
                path_is_within(path, prefix),
                expected,
                "{path} within {prefix}"
            );
        }
    }

    #[test]
    fn test_is_on_writable_mount_respects_path_boundaries() {
        let mounts: HashMap<String, bool> = [
            ("/".to_string(), false),
            ("/srv/data".to_string(), true),
            ("/opt/app".to_string(), true),
        ]
        .into_iter()
        .collect();
        let cases = [
            ("/srv/data", true),
            ("/srv/data/file", true),
            ("/srv/data-old/file", false),
            ("/opt/app", true),
            ("/opt/app/bin/x", true),
            ("/opt/application/bin/x", false),
            ("/opt/app-data", false),
            ("/usr/bin/x", false),
        ];
        for (path, expected) in cases {
            assert_eq!(is_on_writable_mount(path, &mounts), expected, "{path}");
        }

        // The longest containing mount decides, in both directions: a
        // writable root is the fallback, a read-only mount inside a
        // writable one wins, and a trailing slash on a mount point still
        // matches on its boundary.
        let nested: HashMap<String, bool> = [
            ("/".to_string(), true),
            ("/srv".to_string(), false),
            ("/srv/data/".to_string(), true),
            ("/srv/data/cache".to_string(), false),
        ]
        .into_iter()
        .collect();
        let cases = [
            ("/", true),
            ("/usr/bin/x", true),
            ("/srv/x", false),
            ("/srv/data-old/x", false),
            ("/srv/data", true),
            ("/srv/data/file", true),
            ("/srv/data/cache/x", false),
        ];
        for (path, expected) in cases {
            assert_eq!(is_on_writable_mount(path, &nested), expected, "{path}");
        }
    }

    #[test]
    fn test_is_under_service_workdir_respects_path_boundaries() {
        let workdirs = vec!["/opt/app".to_string(), "/srv/www/".to_string()];
        let cases = [
            ("/opt/app", true),
            ("/opt/app/bin/x", true),
            ("/opt/application", false),
            ("/opt/application/bin/x", false),
            ("/opt/app-data/x", false),
            ("/srv/www", true),
            ("/srv/www/index.html", true),
            ("/srv/www2/index.html", false),
        ];
        for (path, expected) in cases {
            assert_eq!(
                is_under_service_workdir(path, &workdirs),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn test_filter_ostree_var_paths_respects_path_boundaries() {
        let cases = [
            ("var/lib/ostree", false),
            ("var/lib/ostree/repo/x", false),
            ("var/lib/ostree-extra/x", true),
            ("var/lib/rpm-ostree/x", false),
            ("var/lib/rpm-ostree-cache/x", true),
            ("var/lib/flatpak", false),
            ("var/lib/flatpak/app", false),
            ("var/lib/flatpak2/app", true),
            ("opt/app/bin/x", true),
        ];
        for (path, kept) in cases {
            let mut section = NonRpmSoftwareSection {
                items: vec![NonRpmItem {
                    path: path.to_string(),
                    ..Default::default()
                }],
                env_files: Vec::new(),
            };
            filter_ostree_var_paths(&mut section);
            assert_eq!(section.items.len() == 1, kept, "{path}");
        }
    }

    // ---- /usr walk: fixture tree tests ----

    /// Directories a stock host's `filesystem` RPM owns, so the walk
    /// reports file-level paths instead of collapsing everything to /usr.
    const FIXTURE_OWNED_DIRS: &[&str] = &[
        "/usr",
        "/usr/bin",
        "/usr/lib",
        "/usr/lib64",
        "/usr/sbin",
        "/usr/share",
    ];

    /// A mock host holding `files` (host-absolute paths), each directory
    /// on the way listing what is below it.
    fn usr_fixture(files: &[&str]) -> MockExecutor {
        let mut exec = MockExecutor::new();
        for file in files {
            exec = exec.with_file(file, "x");
            exec = with_ancestor_dirs(exec, file);
        }
        exec
    }

    /// Register every directory above `path` as listing the next component.
    fn with_ancestor_dirs(mut exec: MockExecutor, path: &str) -> MockExecutor {
        let path = Path::new(path);
        for (dir, entry) in path.ancestors().skip(1).zip(path.ancestors()) {
            let name = entry.file_name().and_then(|n| n.to_str());
            if let (Some(dir), Some(name)) = (dir.to_str(), name) {
                exec = exec.with_dir_entry(dir, name);
            }
        }
        exec
    }

    fn walk_fixture(
        exec: &MockExecutor,
        rpm_owned: &HashSet<String>,
        exclude_paths: &[String],
        language_env_paths: &[String],
    ) -> Vec<String> {
        walk_usr_for_unmanaged(exec, rpm_owned, exclude_paths, language_env_paths)
            .into_iter()
            .map(|e| e.path)
            .collect()
    }

    #[test]
    fn test_usr_walk_reports_unowned_file_in_fixture() {
        // Control for the exclusion tests: without any filter the stray
        // file is reported.
        let root = usr_fixture(&["/usr/bin/stray"]);
        let paths = walk_fixture(&root, &owned_set(FIXTURE_OWNED_DIRS), &[], &[]);
        assert_eq!(paths, vec!["/usr/bin/stray".to_string()]);
    }

    #[test]
    fn test_usr_walk_skips_every_tier2_root_under_usr() {
        let tier2_under_usr: Vec<&str> = UNMANAGED_SCAN_ROOTS
            .iter()
            .copied()
            .filter(|r| r.starts_with(USR_PREFIX))
            .collect();
        assert!(
            tier2_under_usr.contains(&"/usr/local"),
            "fixture assumes /usr/local is a Tier 2 root"
        );

        let mut files: Vec<String> = tier2_under_usr
            .iter()
            .map(|r| format!("{r}/bin/tool"))
            .collect();
        // A sibling that merely shares the prefix is not a Tier 2 root.
        files.push("/usr/localextra/tool".to_string());
        let file_refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let root = usr_fixture(&file_refs);

        let paths = walk_fixture(&root, &owned_set(FIXTURE_OWNED_DIRS), &[], &[]);
        for tier2_root in &tier2_under_usr {
            assert!(
                !paths
                    .iter()
                    .any(|p| p == tier2_root || p.starts_with(&format!("{tier2_root}/"))),
                "{tier2_root} belongs to the Tier 2 walk; got {paths:?}"
            );
        }
        assert_eq!(paths, vec!["/usr/localextra".to_string()]);
    }

    #[test]
    fn test_usr_walk_does_not_report_symlink_under_usr_local() {
        // Regression: a symlink reported by both walks made the second
        // bundler fail with EEXIST (`/usr/local/bin/ng`, an npm global).
        let root = with_ancestor_dirs(
            usr_fixture(&["/usr/local/lib/node_modules/ng/cli.js"]),
            "/usr/local/bin/ng",
        )
        .with_link("/usr/local/bin/ng", "../lib/node_modules/ng/cli.js");

        let paths = walk_fixture(&root, &owned_set(FIXTURE_OWNED_DIRS), &[], &[]);
        assert!(paths.is_empty(), "nothing under /usr/local; got {paths:?}");
    }

    #[test]
    fn test_usr_walk_checks_a_link_by_its_own_path_and_never_follows_it() {
        // A link to a packaged file is reported by its own path, and a
        // link to a directory is reported as itself, not walked into.
        let root = usr_fixture(&["/usr/bin/bash", "/usr/lib/app/stray.so"]);
        let root = with_ancestor_dirs(root, "/usr/bin/custom-link")
            .with_link("/usr/bin/custom-link", "/usr/bin/bash")
            .with_dir_entry("/usr/lib", "applink")
            .with_link("/usr/lib/applink", "/usr/lib/app");
        let mut owned = owned_set(FIXTURE_OWNED_DIRS);
        owned.insert("/usr/bin/bash".to_string());

        let mut paths = walk_fixture(&root, &owned, &[], &[]);
        paths.sort();
        assert_eq!(
            paths,
            vec!["/usr/bin/custom-link", "/usr/lib/app", "/usr/lib/applink"]
        );
    }

    #[test]
    fn test_usr_walk_types_a_single_file_by_its_content_not_its_name() {
        // The path told the old classifier nothing true about these: an
        // extensionless ELF read as a script, a link named `.so` and a
        // text file named `.so.conf` read as ELF, and a text file read as
        // a script.
        let cases: &[(&str, &[u8], FileType)] = &[
            (
                "/usr/bin/tool",
                b"\x7fELF\x02\x01\x01\x00",
                FileType::ElfBinary,
            ),
            (
                "/usr/sbin/helper",
                b"#!/bin/sh\necho hi\n",
                FileType::Script,
            ),
            ("/usr/share/notes.txt", b"plain words\n", FileType::DataFile),
            ("/usr/lib/tool.so.conf", b"key=value\n", FileType::DataFile),
            (
                "/usr/lib64/libstatic.a",
                b"!<arch>\nmember",
                FileType::DataFile,
            ),
            ("/usr/share/custom.jar", b"PK\x03\x04rest", FileType::Jar),
        ];
        let mut root = MockExecutor::new();
        for (path, bytes, _) in cases {
            root = with_ancestor_dirs(root.with_file_bytes(path, bytes), path);
        }
        let root = with_ancestor_dirs(root, "/usr/lib64/libcustom.so")
            .with_link("/usr/lib64/libcustom.so", "libstatic.a");

        let entries = walk_usr_for_unmanaged(&root, &owned_set(FIXTURE_OWNED_DIRS), &[], &[]);
        let typed: HashMap<&str, FileType> = entries
            .iter()
            .map(|e| (e.path.as_str(), e.file_type.clone()))
            .collect();
        for (path, _, expected) in cases {
            assert_eq!(typed.get(path), Some(expected), "{path}");
        }
        assert_eq!(
            typed.get("/usr/lib64/libcustom.so"),
            Some(&FileType::Symlink)
        );
    }

    /// Between the classifier's `lstat` of a regular /usr file and its
    /// magic read, the path is replaced by a link to an ELF file outside
    /// /usr, or by another ELF file. The read refuses both unread, so
    /// the entry is `Other`, never typed from a file outside the tree or
    /// from a file other than the one `lstat` saw, directly or through
    /// the gate, which hands the choice on to the open.
    #[test]
    fn test_usr_file_typing_never_reads_what_replaced_the_file() {
        const ELF: &[u8] = b"\x7fELF\x02\x01\x01\x00";
        let root = MockExecutor::new()
            .with_dir("/home/u", vec!["prog"])
            .with_file_bytes("/home/u/prog", ELF)
            .with_dir("/usr/bin", vec!["linked", "replaced", "other", "to-prog"])
            .with_file_bytes("/usr/bin/linked", b"plain words\n")
            .with_file_bytes("/usr/bin/replaced", b"plain words\n")
            .with_file_bytes("/usr/bin/other", ELF)
            .with_link("/usr/bin/to-prog", "/home/u/prog")
            .with_swap_at_open("/usr/bin/linked", "/usr/bin/to-prog")
            .with_swap_at_open("/usr/bin/replaced", "/usr/bin/other");

        let gate = ScreenedExecutor::new(&root);
        let execs: [(&str, &dyn Executor); 2] = [("direct", &root), ("gated", &gate)];
        for (how, exec) in execs {
            for path in ["/usr/bin/linked", "/usr/bin/replaced"] {
                assert_eq!(
                    classify_usr_file_type(exec, path),
                    FileType::Other,
                    "{how} {path}"
                );
            }
        }
        for path in ["/usr/bin/linked", "/usr/bin/replaced", "/home/u/prog"] {
            assert!(!root.was_read(path), "{path}: {:?}", root.read_log());
        }
    }

    #[test]
    fn test_usr_walk_honors_exclude_paths() {
        let root = usr_fixture(&["/usr/lib/myapp/libfoo.so", "/usr/lib/other/libbar.so"]);
        let exclude = vec!["/usr/lib/myapp".to_string()];
        let paths = walk_fixture(&root, &owned_set(FIXTURE_OWNED_DIRS), &exclude, &[]);
        assert_eq!(paths, vec!["/usr/lib/other".to_string()]);
    }

    #[test]
    fn test_usr_walk_honors_language_env_paths() {
        let root = usr_fixture(&["/usr/share/myenv/lib/site.py", "/usr/share/stray/data.bin"]);
        let language_envs = vec!["/usr/share/myenv".to_string()];
        let paths = walk_fixture(&root, &owned_set(FIXTURE_OWNED_DIRS), &[], &language_envs);
        assert_eq!(paths, vec!["/usr/share/stray".to_string()]);
    }

    #[test]
    fn test_usr_walk_exclude_path_with_trailing_slash_prunes_contents() {
        // `--exclude-path /usr/lib/myapp/` is how shell completion spells
        // the directory. The filter ignores a trailing slash, as in the
        // Tier 2 walk, so it still prunes everything beneath it.
        let root = usr_fixture(&["/usr/lib/myapp/libfoo.so", "/usr/lib/other/libbar.so"]);
        let exclude = vec!["/usr/lib/myapp/".to_string()];
        let paths = walk_fixture(&root, &owned_set(FIXTURE_OWNED_DIRS), &exclude, &[]);
        assert_eq!(paths, vec!["/usr/lib/other".to_string()]);
    }

    #[test]
    fn test_usr_walk_path_lists_match_on_path_boundary() {
        // A path list entry covers the path itself and everything under
        // it, never a sibling that merely shares its leading characters.
        let root = usr_fixture(&[
            "/usr/lib/app/bin/x",
            "/usr/lib/app-data/y",
            "/usr/lib/app.conf",
        ]);
        // The no-filter case proves the fixture reports `/usr/lib/app`
        // at all, so the filtered cases are not passing vacuously.
        let everything: &[&str] = &["/usr/lib/app", "/usr/lib/app-data", "/usr/lib/app.conf"];
        let not_hidden: &[&str] = &["/usr/lib/app-data", "/usr/lib/app.conf"];
        let cases: &[(&[&str], &[&str], &[&str])] = &[
            (&[], &[], everything),
            (&["/usr/lib/app"], &[], not_hidden),
            (&["/usr/lib/app/"], &[], not_hidden),
            (&[], &["/usr/lib/app"], not_hidden),
            (&[], &["/usr/lib/app/"], not_hidden),
        ];
        for (exclude, language_envs, expected) in cases {
            let exclude: Vec<String> = exclude.iter().map(|s| s.to_string()).collect();
            let language_envs: Vec<String> = language_envs.iter().map(|s| s.to_string()).collect();
            let mut paths = walk_fixture(
                &root,
                &owned_set(FIXTURE_OWNED_DIRS),
                &exclude,
                &language_envs,
            );
            paths.sort();
            assert_eq!(
                paths, *expected,
                "exclude {exclude:?}, language envs {language_envs:?}"
            );
        }
    }

    #[test]
    fn test_usr_walk_stays_under_usr() {
        // The host holds more than /usr; only its /usr is walked.
        let root = usr_fixture(&["/usr/bin/stray", "/opt/stray/tool", "/etc/stray.conf"]);
        let paths = walk_fixture(&root, &owned_set(FIXTURE_OWNED_DIRS), &[], &[]);
        assert_eq!(paths, vec!["/usr/bin/stray".to_string()]);
    }

    /// Owned set as `try_build_rpm_owned_set` produces it from rpmdb output,
    /// so the walk tests exercise the real normalization.
    fn owned_set_from_rpmdb(recorded: &[&str]) -> HashSet<String> {
        let mut stdout = String::new();
        for path in FIXTURE_OWNED_DIRS.iter().chain(recorded) {
            // State 0: installed, as `rpm -qf` counts it.
            stdout.push_str(&format!("0 {path}\n"));
        }
        let exec = MockExecutor::new().with_command(
            &format!(
                "rpm --query --all --qf {}",
                crate::rpm_ownership::OWNED_PATHS_QUERY_FORMAT
            ),
            ExecResult {
                stdout,
                exit_code: 0,
                ..Default::default()
            },
        );
        crate::rpm_ownership::try_build_rpm_owned_set(&exec).expect("the rpm query succeeds")
    }

    #[test]
    fn test_usr_walk_matches_legacy_recorded_paths_after_usrmerge() {
        // The rpmdb records the pre-usrmerge path; the walk sees /usr.
        let root = usr_fixture(&[
            "/usr/lib/modules/x/y.ko",
            "/usr/lib64/libgcc_s.so.1",
            "/usr/bin/legacy-tool",
            "/usr/sbin/legacy-daemon",
            "/usr/lib/stray/unowned.so",
        ]);
        let owned = owned_set_from_rpmdb(&[
            "/lib/modules",
            "/lib/modules/x",
            "/lib/modules/x/y.ko",
            "/lib64/libgcc_s.so.1",
            "/bin/legacy-tool",
            "/sbin/legacy-daemon",
        ]);
        let paths = walk_fixture(&root, &owned, &[], &[]);
        // Only the genuinely unowned file is left; the normalization
        // must not blanket-suppress /usr/lib.
        assert_eq!(paths, vec!["/usr/lib/stray".to_string()]);
    }

    #[test]
    fn test_usr_walk_still_matches_paths_recorded_under_usr() {
        let root = usr_fixture(&["/usr/lib/modules/x/y.ko"]);
        let owned = owned_set_from_rpmdb(&[
            "/usr/lib/modules",
            "/usr/lib/modules/x",
            "/usr/lib/modules/x/y.ko",
        ]);
        let paths = walk_fixture(&root, &owned, &[], &[]);
        assert!(paths.is_empty(), "{paths:?}");
    }

    // ---- UnmanagedUsrEntry serde roundtrip ----

    #[test]
    fn test_unmanaged_usr_entry_roundtrip() {
        let entry = UnmanagedUsrEntry {
            path: "/usr/lib64/myapp".to_string(),
            file_count: 5,
            total_size_bytes: 10240,
            file_type: FileType::Other,
            disposition: Disposition::included(),
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: UnmanagedUsrEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(entry, parsed);
    }

    #[test]
    fn test_unmanaged_file_section_with_usr_entries_roundtrip() {
        let section = UnmanagedFileSection {
            items: vec![],
            usr_entries: vec![UnmanagedUsrEntry {
                path: "/usr/lib64/custom".to_string(),
                file_count: 3,
                total_size_bytes: 4096,
                file_type: FileType::ElfBinary,
                disposition: Disposition::included(),
            }],
            total_size: 0,
            total_count: 0,
            withheld: Vec::new(),
        };
        let json = serde_json::to_string(&section).unwrap();
        let deser: UnmanagedFileSection = serde_json::from_str(&json).unwrap();
        assert_eq!(section, deser);
    }

    #[test]
    fn test_unmanaged_file_section_defaults_have_empty_usr_entries() {
        // Backward compat: old JSON without usr_entries should deserialize fine.
        let json = r#"{"items":[],"total_size":0,"total_count":0}"#;
        let deser: UnmanagedFileSection = serde_json::from_str(json).unwrap();
        assert!(deser.usr_entries.is_empty());
    }

    // ---- npm global package detection tests ----

    #[test]
    fn test_npm_global_merge_npm_list_and_dir_walk() {
        // npm list -g + directory walk both available: merge, prefer npm list versions.
        let exec = MockExecutor::new()
            // discover_npm_global_prefixes: npm root -g succeeds
            .with_command(
                "npm root -g",
                ExecResult {
                    stdout: "/usr/lib/node_modules\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // parse_npm_list_global: npm list -g --json succeeds
            .with_command(
                "npm list -g --json",
                ExecResult {
                    stdout: r#"{
                        "dependencies": {
                            "express": {"version": "4.19.0"},
                            "typescript": {"version": "5.4.0"}
                        }
                    }"#
                    .to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // walk_npm_global_prefix: ls prefix
            .with_command(
                "ls -1 /usr/lib/node_modules",
                ExecResult {
                    stdout: "express\ntypescript\nlodash\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // read_npm_package_json for each dir entry
            .with_file(
                "/usr/lib/node_modules/express/package.json",
                r#"{"name": "express", "version": "4.18.0"}"#,
            )
            .with_file(
                "/usr/lib/node_modules/typescript/package.json",
                r#"{"name": "typescript", "version": "5.3.0"}"#,
            )
            .with_file(
                "/usr/lib/node_modules/lodash/package.json",
                r#"{"name": "lodash", "version": "4.17.21"}"#,
            )
            // rpm filter: none owned by RPM
            .with_command(
                "rpm -qf /usr/lib/node_modules/express",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            )
            .with_command(
                "rpm -qf /usr/lib/node_modules/typescript",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            )
            .with_command(
                "rpm -qf /usr/lib/node_modules/lodash",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_global_packages(&exec, &mut section);

        assert_eq!(section.items.len(), 1, "one item per prefix");
        let item = &section.items[0];
        assert_eq!(item.method, "npm global");
        assert_eq!(item.confidence, "high");
        assert_eq!(item.path, "usr/lib/node_modules");
        assert!(item.disposition.is_included());

        // npm list versions should win over dir walk versions.
        let express = item.packages.iter().find(|p| p.name == "express").unwrap();
        assert_eq!(express.version, "4.19.0", "npm list version should win");

        let ts = item
            .packages
            .iter()
            .find(|p| p.name == "typescript")
            .unwrap();
        assert_eq!(ts.version, "5.4.0", "npm list version should win");

        // lodash only in dir walk — should still appear.
        let lodash = item.packages.iter().find(|p| p.name == "lodash").unwrap();
        assert_eq!(lodash.version, "4.17.21");

        assert_eq!(item.packages.len(), 3);
    }

    #[test]
    fn test_npm_global_fallback_dir_walk_only() {
        // npm not on PATH: directory walk fallback only (medium confidence).
        let exec = MockExecutor::new()
            // npm root -g fails (npm not on PATH)
            // MockExecutor returns exit_code 127 for unknown commands,
            // which is what happens when npm is not installed.
            // fallback: test -d /usr/lib/node_modules succeeds
            .with_command(
                "test -d /usr/lib/node_modules",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // npm list -g --json also fails (no npm)
            // ls prefix
            .with_command(
                "ls -1 /usr/lib/node_modules",
                ExecResult {
                    stdout: "express\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "/usr/lib/node_modules/express/package.json",
                r#"{"name": "express", "version": "4.18.2"}"#,
            )
            // rpm filter: not owned
            .with_command(
                "rpm -qf /usr/lib/node_modules/express",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_global_packages(&exec, &mut section);

        assert_eq!(section.items.len(), 1);
        let item = &section.items[0];
        assert_eq!(item.method, "npm global");
        assert_eq!(
            item.confidence, "medium",
            "should be medium without npm list"
        );
        assert_eq!(item.packages.len(), 1);
        assert_eq!(item.packages[0].name, "express");
        assert_eq!(item.packages[0].version, "4.18.2");
    }

    #[test]
    fn npm_global_path_strips_every_leading_slash() {
        // `npm root -g` echoes whatever the prefix config holds, doubled
        // root included. It must normalize like every other collector path.
        let exec = MockExecutor::new()
            .with_command(
                "npm root -g",
                ExecResult {
                    stdout: "//usr/lib/node_modules\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "ls -1 //usr/lib/node_modules",
                ExecResult {
                    stdout: "express\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "//usr/lib/node_modules/express/package.json",
                r#"{"name": "express", "version": "4.18.2"}"#,
            )
            .with_command(
                "rpm -qf //usr/lib/node_modules/express",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_global_packages(&exec, &mut section);

        assert_eq!(section.items.len(), 1);
        assert_eq!(
            section.items[0].path, "usr/lib/node_modules",
            "every leading slash must be stripped, not just the first"
        );
    }

    #[test]
    fn test_npm_global_scoped_packages() {
        // Scoped packages (@angular/cli, @types/node) discovered.
        let exec = MockExecutor::new()
            .with_command(
                "npm root -g",
                ExecResult {
                    stdout: "/usr/lib/node_modules\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // npm list -g returns scoped packages too
            .with_command(
                "npm list -g --json",
                ExecResult {
                    stdout: r#"{
                        "dependencies": {
                            "@angular/cli": {"version": "17.0.0"}
                        }
                    }"#
                    .to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // ls prefix: shows @angular scope dir
            .with_command(
                "ls -1 /usr/lib/node_modules",
                ExecResult {
                    stdout: "@angular\n@types\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // ls scoped dirs
            .with_command(
                "ls -1 /usr/lib/node_modules/@angular",
                ExecResult {
                    stdout: "cli\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "ls -1 /usr/lib/node_modules/@types",
                ExecResult {
                    stdout: "node\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // package.json files
            .with_file(
                "/usr/lib/node_modules/@angular/cli/package.json",
                r#"{"name": "@angular/cli", "version": "16.0.0"}"#,
            )
            .with_file(
                "/usr/lib/node_modules/@types/node/package.json",
                r#"{"name": "@types/node", "version": "20.0.0"}"#,
            )
            // rpm filter: not owned
            .with_command(
                "rpm -qf /usr/lib/node_modules/@angular/cli",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            )
            .with_command(
                "rpm -qf /usr/lib/node_modules/@types/node",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_global_packages(&exec, &mut section);

        assert_eq!(section.items.len(), 1);
        let item = &section.items[0];

        // @angular/cli: npm list version (17.0.0) should win over dir walk (16.0.0).
        let angular = item
            .packages
            .iter()
            .find(|p| p.name == "@angular/cli")
            .unwrap();
        assert_eq!(angular.version, "17.0.0");

        // @types/node: only in dir walk.
        let types_node = item
            .packages
            .iter()
            .find(|p| p.name == "@types/node")
            .unwrap();
        assert_eq!(types_node.version, "20.0.0");

        assert_eq!(item.packages.len(), 2);
    }

    #[test]
    fn test_npm_global_rpm_owned_filtered() {
        // RPM-owned packages are filtered out.
        let exec = MockExecutor::new()
            .with_command(
                "npm root -g",
                ExecResult {
                    stdout: "/usr/lib/node_modules\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "npm list -g --json",
                ExecResult {
                    stdout: r#"{
                        "dependencies": {
                            "npm": {"version": "10.0.0"},
                            "express": {"version": "4.18.2"}
                        }
                    }"#
                    .to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "ls -1 /usr/lib/node_modules",
                ExecResult {
                    stdout: "npm\nexpress\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "/usr/lib/node_modules/npm/package.json",
                r#"{"name": "npm", "version": "10.0.0"}"#,
            )
            .with_file(
                "/usr/lib/node_modules/express/package.json",
                r#"{"name": "express", "version": "4.18.2"}"#,
            )
            // npm is RPM-owned, express is not.
            .with_command(
                "rpm -qf /usr/lib/node_modules/npm",
                ExecResult {
                    stdout: "npm-10.0.0-1.el9.x86_64\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "rpm -qf /usr/lib/node_modules/express",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_global_packages(&exec, &mut section);

        assert_eq!(section.items.len(), 1);
        let item = &section.items[0];
        assert_eq!(item.packages.len(), 1, "RPM-owned npm should be filtered");
        assert_eq!(item.packages[0].name, "express");
    }

    #[test]
    fn test_npm_global_multiple_prefixes() {
        // Multiple prefixes produce separate NonRpmItem entries.
        // npm list fails — each prefix relies on dir walk only,
        // isolating the "separate item per prefix" concern.
        let exec = MockExecutor::new()
            // npm root -g returns one prefix
            .with_command(
                "npm root -g",
                ExecResult {
                    stdout: "/usr/local/lib/node_modules\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // fallback: /usr/lib/node_modules also exists
            .with_command(
                "test -d /usr/lib/node_modules",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // npm list fails (isolate dir walk per prefix)
            .with_command(
                "npm list -g --json",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            )
            // ls first prefix
            .with_command(
                "ls -1 /usr/local/lib/node_modules",
                ExecResult {
                    stdout: "yarn\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "/usr/local/lib/node_modules/yarn/package.json",
                r#"{"name": "yarn", "version": "1.22.0"}"#,
            )
            .with_command(
                "rpm -qf /usr/local/lib/node_modules/yarn",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            )
            // ls second prefix
            .with_command(
                "ls -1 /usr/lib/node_modules",
                ExecResult {
                    stdout: "eslint\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "/usr/lib/node_modules/eslint/package.json",
                r#"{"name": "eslint", "version": "8.50.0"}"#,
            )
            .with_command(
                "rpm -qf /usr/lib/node_modules/eslint",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_global_packages(&exec, &mut section);

        assert_eq!(section.items.len(), 2, "separate item per prefix");

        let local_item = section
            .items
            .iter()
            .find(|i| i.path == "usr/local/lib/node_modules")
            .expect("should have usr/local prefix item");
        assert_eq!(local_item.packages.len(), 1);
        assert_eq!(local_item.packages[0].name, "yarn");
        assert_eq!(
            local_item.confidence, "medium",
            "no npm list -> medium confidence"
        );

        let lib_item = section
            .items
            .iter()
            .find(|i| i.path == "usr/lib/node_modules")
            .expect("should have usr/lib prefix item");
        assert_eq!(lib_item.packages.len(), 1);
        assert_eq!(lib_item.packages[0].name, "eslint");
    }

    #[test]
    fn test_npm_global_npm_list_bound_to_root_prefix_only() {
        // Regression: npm list -g results must only be merged into the
        // prefix that `npm root -g` reported. Other prefixes should
        // contain only their own directory-walk packages.
        let exec = MockExecutor::new()
            // npm root -g returns /usr/lib/node_modules
            .with_command(
                "npm root -g",
                ExecResult {
                    stdout: "/usr/lib/node_modules\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // /usr/local/lib/node_modules also exists as a fallback
            .with_command(
                "test -d /usr/local/lib/node_modules",
                ExecResult {
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // npm list -g succeeds with pm2 and typescript
            .with_command(
                "npm list -g --json",
                ExecResult {
                    stdout: r#"{
                        "dependencies": {
                            "pm2": {"version": "5.3.0"},
                            "typescript": {"version": "5.4.0"}
                        }
                    }"#
                    .to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // dir walk for /usr/lib/node_modules: pm2 and typescript
            .with_command(
                "ls -1 /usr/lib/node_modules",
                ExecResult {
                    stdout: "pm2\ntypescript\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "/usr/lib/node_modules/pm2/package.json",
                r#"{"name": "pm2", "version": "5.2.0"}"#,
            )
            .with_file(
                "/usr/lib/node_modules/typescript/package.json",
                r#"{"name": "typescript", "version": "5.3.0"}"#,
            )
            .with_command(
                "rpm -qf /usr/lib/node_modules/pm2",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            )
            .with_command(
                "rpm -qf /usr/lib/node_modules/typescript",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            )
            // dir walk for /usr/local/lib/node_modules: nodemon only
            .with_command(
                "ls -1 /usr/local/lib/node_modules",
                ExecResult {
                    stdout: "nodemon\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "/usr/local/lib/node_modules/nodemon/package.json",
                r#"{"name": "nodemon", "version": "3.1.0"}"#,
            )
            .with_command(
                "rpm -qf /usr/local/lib/node_modules/nodemon",
                ExecResult {
                    exit_code: 1,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_global_packages(&exec, &mut section);

        assert_eq!(section.items.len(), 2, "one item per prefix");

        // npm root prefix: gets npm list data merged, high confidence.
        let root_item = section
            .items
            .iter()
            .find(|i| i.path == "usr/lib/node_modules")
            .expect("should have npm root prefix item");
        assert_eq!(
            root_item.confidence, "high",
            "npm root prefix with npm list data should be high confidence"
        );
        assert_eq!(root_item.packages.len(), 2);
        assert!(
            root_item.packages.iter().any(|p| p.name == "pm2"),
            "pm2 should appear in npm root prefix"
        );
        assert!(
            root_item.packages.iter().any(|p| p.name == "typescript"),
            "typescript should appear in npm root prefix"
        );
        // npm list versions should win over dir walk versions.
        let pm2 = root_item.packages.iter().find(|p| p.name == "pm2").unwrap();
        assert_eq!(pm2.version, "5.3.0", "npm list version should win");

        // Fallback prefix: dir walk only, medium confidence.
        let fallback_item = section
            .items
            .iter()
            .find(|i| i.path == "usr/local/lib/node_modules")
            .expect("should have fallback prefix item");
        assert_eq!(
            fallback_item.confidence, "medium",
            "non-root prefix should be medium confidence"
        );
        assert_eq!(
            fallback_item.packages.len(),
            1,
            "fallback prefix should only have its own dir-walk packages"
        );
        assert_eq!(fallback_item.packages[0].name, "nodemon");
        assert_eq!(fallback_item.packages[0].version, "3.1.0");

        // No cross-contamination: pm2/typescript must NOT appear in fallback.
        assert!(
            !fallback_item.packages.iter().any(|p| p.name == "pm2"),
            "pm2 must not leak into fallback prefix"
        );
        assert!(
            !fallback_item
                .packages
                .iter()
                .any(|p| p.name == "typescript"),
            "typescript must not leak into fallback prefix"
        );
    }

    #[test]
    fn test_npm_global_empty_prefix_no_item() {
        // Empty prefix (no packages after filtering) produces no item.
        let exec = MockExecutor::new()
            .with_command(
                "npm root -g",
                ExecResult {
                    stdout: "/usr/lib/node_modules\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "npm list -g --json",
                ExecResult {
                    stdout: r#"{"dependencies": {"npm": {"version": "10.0.0"}}}"#.to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_command(
                "ls -1 /usr/lib/node_modules",
                ExecResult {
                    stdout: "npm\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            .with_file(
                "/usr/lib/node_modules/npm/package.json",
                r#"{"name": "npm", "version": "10.0.0"}"#,
            )
            // npm is RPM-owned — will be filtered, leaving empty list.
            .with_command(
                "rpm -qf /usr/lib/node_modules/npm",
                ExecResult {
                    stdout: "npm-10.0.0-1.el9.x86_64\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        scan_npm_global_packages(&exec, &mut section);

        assert_eq!(
            section.items.len(),
            0,
            "empty prefix should not produce an item"
        );
    }

    // ---- Task 3: C-extension detection tests ----

    #[test]
    fn test_c_extension_package_subdirectory() {
        // Venv with .so in package subdirectory (e.g., numpy/core/_multiarray.so).
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["venv"])
            .with_dir("/opt/myapp/venv", vec!["pyvenv.cfg", "lib"])
            .with_file(
                "/opt/myapp/venv/pyvenv.cfg",
                "home = /usr/bin\nversion = 3.9.18\n",
            )
            .with_dir("/opt/myapp/venv/lib", vec!["python3.9"])
            .with_dir("/opt/myapp/venv/lib/python3.9", vec!["site-packages"])
            .with_dir(
                "/opt/myapp/venv/lib/python3.9/site-packages",
                vec!["numpy-1.24.0.dist-info"],
            )
            .with_command(
                "pip list --path /opt/myapp/venv/lib/python3.9/site-packages --format json",
                ExecResult {
                    stdout: r#"[{"name":"numpy","version":"1.24.0"}]"#.to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // find detects .so file in numpy/core subdirectory.
            .with_command(
                "find /opt/myapp/venv/lib/python3.9/site-packages -name *.so -type f -print -quit",
                ExecResult {
                    stdout:
                        "/opt/myapp/venv/lib/python3.9/site-packages/numpy/core/_multiarray.so\n"
                            .to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        let rpm_state = empty_rpm_state();

        scan_python_venvs(
            &exec,
            &mut section,
            &mut warnings,
            Some(&rpm_state),
            &default_scan_roots(),
        );

        assert_eq!(section.items.len(), 1);
        let item = &section.items[0];
        assert!(
            item.has_c_extensions,
            "should detect C extension in package subdirectory"
        );
    }

    #[test]
    fn test_c_extension_top_level() {
        // Venv with top-level .so (e.g., ujson.cpython-311-x86_64-linux-gnu.so).
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["venv"])
            .with_dir("/opt/myapp/venv", vec!["pyvenv.cfg", "lib"])
            .with_file(
                "/opt/myapp/venv/pyvenv.cfg",
                "home = /usr/bin\nversion = 3.11.5\n",
            )
            .with_dir("/opt/myapp/venv/lib", vec!["python3.11"])
            .with_dir("/opt/myapp/venv/lib/python3.11", vec!["site-packages"])
            .with_dir(
                "/opt/myapp/venv/lib/python3.11/site-packages",
                vec!["ujson-5.8.0.dist-info"],
            )
            .with_command(
                "pip list --path /opt/myapp/venv/lib/python3.11/site-packages --format json",
                ExecResult {
                    stdout: r#"[{"name":"ujson","version":"5.8.0"}]"#.to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // find detects top-level .so in site-packages.
            .with_command(
                "find /opt/myapp/venv/lib/python3.11/site-packages -name *.so -type f -print -quit",
                ExecResult {
                    stdout: "/opt/myapp/venv/lib/python3.11/site-packages/ujson.cpython-311-x86_64-linux-gnu.so\n".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        let rpm_state = empty_rpm_state();

        scan_python_venvs(
            &exec,
            &mut section,
            &mut warnings,
            Some(&rpm_state),
            &default_scan_roots(),
        );

        assert_eq!(section.items.len(), 1);
        let item = &section.items[0];
        assert!(item.has_c_extensions, "should detect top-level C extension");
    }

    #[test]
    fn test_no_c_extensions() {
        // Venv with pure Python packages only (no .so files).
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["myapp"])
            .with_dir("/opt/myapp", vec!["venv"])
            .with_dir("/opt/myapp/venv", vec!["pyvenv.cfg", "lib"])
            .with_file(
                "/opt/myapp/venv/pyvenv.cfg",
                "home = /usr/bin\nversion = 3.9.18\n",
            )
            .with_dir("/opt/myapp/venv/lib", vec!["python3.9"])
            .with_dir("/opt/myapp/venv/lib/python3.9", vec!["site-packages"])
            .with_dir(
                "/opt/myapp/venv/lib/python3.9/site-packages",
                vec!["flask-2.3.3.dist-info"],
            )
            .with_command(
                "pip list --path /opt/myapp/venv/lib/python3.9/site-packages --format json",
                ExecResult {
                    stdout: r#"[{"name":"flask","version":"2.3.3"}]"#.to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            )
            // find returns no output (no .so files found).
            .with_command(
                "find /opt/myapp/venv/lib/python3.9/site-packages -name *.so -type f -print -quit",
                ExecResult {
                    stdout: "".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection::default();
        let mut warnings = Vec::new();
        let rpm_state = empty_rpm_state();

        scan_python_venvs(
            &exec,
            &mut section,
            &mut warnings,
            Some(&rpm_state),
            &default_scan_roots(),
        );

        assert_eq!(section.items.len(), 1);
        let item = &section.items[0];
        assert!(
            !item.has_c_extensions,
            "should not detect C extensions when none present"
        );
    }

    // ---- Symlink containment tests ----

    #[test]
    fn test_should_skip_directory_regular_dir() {
        // Regular directory (not a symlink) should NOT be skipped.
        let exec = MockExecutor::new().with_dir("/opt/app/subdir", vec!["file.txt"]);
        let mut visited = HashSet::new();
        assert!(
            !should_skip_directory(&exec, "/opt/app/subdir", "/opt", &mut visited),
            "regular directory should not be skipped"
        );
    }

    #[test]
    fn test_should_skip_directory_symlink_outside_root() {
        // Symlink pointing outside the scan root should be skipped.
        let exec = MockExecutor::new()
            .with_dir("/opt/app/escape", vec!["shadow"])
            .with_link("/opt/app/escape", "/etc/sensitive");
        let mut visited = HashSet::new();
        assert!(
            should_skip_directory(&exec, "/opt/app/escape", "/opt", &mut visited),
            "symlink outside scan root should be skipped"
        );
    }

    #[test]
    fn test_should_skip_directory_symlink_within_root() {
        // Symlink staying within the scan root should NOT be skipped.
        let exec = MockExecutor::new()
            .with_dir("/opt/app/link", vec!["config.yml"])
            .with_link("/opt/app/link", "/opt/app/real");
        let mut visited = HashSet::new();
        assert!(
            !should_skip_directory(&exec, "/opt/app/link", "/opt", &mut visited),
            "symlink within scan root should not be skipped"
        );
    }

    #[test]
    fn test_should_skip_directory_dangling_symlink() {
        // Dangling symlink (resolve fails) should be skipped (fail closed).
        let exec = MockExecutor::new().with_link("/opt/app/broken", "/nonexistent/target");
        let mut visited = HashSet::new();
        assert!(
            should_skip_directory(&exec, "/opt/app/broken", "/opt", &mut visited),
            "dangling symlink should be skipped"
        );
    }

    #[test]
    fn test_should_skip_directory_cycle_detection() {
        // Two symlinks resolving to the same target: second visit should be skipped.
        let exec = MockExecutor::new()
            .with_dir("/opt/app/link1", vec!["data"])
            .with_link("/opt/app/link1", "/opt/app/real")
            .with_dir("/opt/app/link2", vec!["data"])
            .with_link("/opt/app/link2", "/opt/app/real");
        let mut visited = HashSet::new();
        // First visit succeeds.
        assert!(
            !should_skip_directory(&exec, "/opt/app/link1", "/opt", &mut visited),
            "first visit to resolved target should not be skipped"
        );
        // Second visit to same resolved target should be skipped.
        assert!(
            should_skip_directory(&exec, "/opt/app/link2", "/opt", &mut visited),
            "second visit to same resolved target should be skipped (cycle)"
        );
    }

    #[test]
    fn test_self_referencing_symlink_loop_completes() {
        // A symlink loop: /opt/app/loop -> /opt/app/loop.
        // resolve_final_target detects the loop and returns Err,
        // so should_skip_directory returns true (fail closed).
        let exec = MockExecutor::new()
            .with_dir("/opt/app/loop", vec!["secret.txt"])
            .with_link("/opt/app/loop", "/opt/app/loop");
        let mut visited = HashSet::new();
        assert!(
            should_skip_directory(&exec, "/opt/app/loop", "/opt", &mut visited),
            "self-referencing symlink loop should be skipped"
        );
    }

    #[test]
    fn test_walk_for_elf_binaries_skips_symlink_outside_root() {
        // /opt/app/escape -> /usr/bin (outside /opt scan root).
        // Files under /usr/bin should NOT be found.
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["app"])
            .with_dir("/opt/app", vec!["real", "escape"])
            .with_dir("/opt/app/real", vec!["mybin"])
            .with_dir("/opt/app/escape", vec!["leaked_bin"])
            .with_link("/opt/app/escape", "/usr/bin")
            .with_file_bytes("/opt/app/real/mybin", ELF_HEAD)
            .with_file_bytes("/usr/bin/leaked_bin", ELF_HEAD)
            // mybin is a regular file (read_dir fails), detected via `file -b`
            .with_command(
                "file -b /opt/app/real/mybin",
                ExecResult {
                    stdout: "ELF 64-bit LSB executable".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection {
            items: Vec::new(),
            env_files: Vec::new(),
        };
        let mut visited = HashSet::new();
        walk_for_elf_binaries(
            &exec,
            "/opt",
            &mut section,
            &OwnedPaths {
                recorded: &HashSet::new(),
                by_directory: HashMap::new(),
            },
            true,
            "/opt",
            &mut visited,
        );

        // mybin should be found (regular file under real dir).
        assert!(
            section.items.iter().any(|i| i.path.contains("mybin")),
            "should find mybin under real directory"
        );
        // leaked_bin should NOT be found (under symlink outside root).
        assert!(
            !section.items.iter().any(|i| i.path.contains("leaked_bin")),
            "should not find leaked_bin under symlinked escape dir"
        );
    }

    #[test]
    fn test_walk_for_elf_binaries_follows_symlink_within_root() {
        // /opt/app/link -> /opt/app/real (stays within /opt scan root).
        // Files under the symlink should still be found.
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["app"])
            .with_dir("/opt/app", vec!["link"])
            .with_dir("/opt/app/link", vec!["goodbin"])
            .with_link("/opt/app/link", "/opt/app/real")
            .with_file_bytes("/opt/app/real/goodbin", ELF_HEAD)
            .with_command(
                "file -b /opt/app/link/goodbin",
                ExecResult {
                    stdout: "ELF 64-bit LSB executable".to_string(),
                    exit_code: 0,
                    ..Default::default()
                },
            );

        let mut section = NonRpmSoftwareSection {
            items: Vec::new(),
            env_files: Vec::new(),
        };
        let mut visited = HashSet::new();
        walk_for_elf_binaries(
            &exec,
            "/opt",
            &mut section,
            &OwnedPaths {
                recorded: &HashSet::new(),
                by_directory: HashMap::new(),
            },
            true,
            "/opt",
            &mut visited,
        );

        assert!(
            section.items.iter().any(|i| i.path.contains("goodbin")),
            "should find goodbin under within-root symlinked dir"
        );
    }

    #[test]
    fn test_find_files_matching_skips_symlink_outside_root() {
        // /opt/app/escape -> /etc (outside scan root).
        // A .env file under /etc should NOT be found.
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["app"])
            .with_dir("/opt/app", vec!["real", "escape"])
            .with_dir("/opt/app/real", vec![".env"])
            .with_file("/opt/app/real/.env", "KEY=value")
            .with_dir("/opt/app/escape", vec![".env"])
            .with_file("/opt/app/escape/.env", "LEAKED=secret")
            .with_link("/opt/app/escape", "/etc");

        let mut found = Vec::new();
        let mut visited = HashSet::new();
        find_files_matching(&exec, "/opt", ".env", "/opt", &mut visited, &mut |path| {
            found.push(path.to_string());
        });

        assert!(
            found.iter().any(|p| p.contains("real/.env")),
            "should find .env in real directory"
        );
        assert!(
            !found.iter().any(|p| p.contains("escape")),
            "should not find .env under symlinked escape dir"
        );
    }

    #[test]
    fn test_find_files_matching_normal_subdir_walked() {
        // Normal subdirectories (no symlinks) should be walked normally.
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["app"])
            .with_dir("/opt/app", vec!["sub1", "sub2"])
            .with_dir("/opt/app/sub1", vec!["package.json"])
            .with_file("/opt/app/sub1/package.json", "{}")
            .with_dir("/opt/app/sub2", vec!["deep"])
            .with_dir("/opt/app/sub2/deep", vec!["package.json"])
            .with_file("/opt/app/sub2/deep/package.json", "{}");

        let mut found = Vec::new();
        let mut visited = HashSet::new();
        find_files_matching(
            &exec,
            "/opt",
            "package.json",
            "/opt",
            &mut visited,
            &mut |path| {
                found.push(path.to_string());
            },
        );

        assert_eq!(found.len(), 2, "should find both package.json files");
        assert!(found.iter().any(|p| p.contains("sub1/package.json")));
        assert!(found.iter().any(|p| p.contains("sub2/deep/package.json")));
    }

    #[test]
    fn test_find_git_configs_skips_symlink_outside_root() {
        // /opt/projects/escape -> /home/user (outside /opt).
        // Git repos under /home/user should NOT be found.
        let exec = MockExecutor::new()
            .with_dir("/opt", vec!["projects"])
            .with_dir("/opt/projects", vec!["legit", "escape"])
            .with_dir("/opt/projects/legit", vec![".git"])
            .with_dir("/opt/projects/legit/.git", vec!["config"])
            .with_file(
                "/opt/projects/legit/.git/config",
                "[remote \"origin\"]\n\turl = https://github.com/legit/repo.git\n",
            )
            .with_dir("/opt/projects/escape", vec![".git"])
            .with_link("/opt/projects/escape", "/home/user/projects");

        let mut section = NonRpmSoftwareSection {
            items: Vec::new(),
            env_files: Vec::new(),
        };
        let mut redaction_hints = Vec::new();
        let mut visited = HashSet::new();
        find_git_configs(
            &exec,
            "/opt",
            &mut section,
            &mut redaction_hints,
            "/opt",
            &mut visited,
        );

        assert_eq!(
            section.items.len(),
            1,
            "should find only the legit git repo"
        );
        assert!(
            section.items[0].path.contains("legit"),
            "found repo should be the legit one"
        );
    }

    #[test]
    fn test_should_skip_directory_prefix_containment() {
        // Symlink resolving to /var/www2 with scan_root /var/www should be REJECTED.
        // A raw string starts_with check would incorrectly accept "/var/www2"
        // because "/var/www2".starts_with("/var/www") is true.
        // Path::starts_with does component-aware matching and correctly rejects it.
        let exec = MockExecutor::new()
            .with_dir("/var/www/link", vec!["index.html"])
            .with_link("/var/www/link", "/var/www2/something");
        let mut visited = HashSet::new();
        assert!(
            should_skip_directory(&exec, "/var/www/link", "/var/www", &mut visited),
            "symlink to /var/www2 should be rejected when scan_root is /var/www"
        );
    }

    #[test]
    fn test_find_site_packages_walk_skips_symlink_outside_root() {
        // Symlink inside a venv pointing outside the root should be skipped.
        // Without the guard, the walker would follow the escape symlink and
        // find the external site-packages directory.
        let exec = MockExecutor::new()
            .with_dir("/opt/venv/lib", vec!["escape"])
            .with_dir("/opt/venv/lib/escape", vec!["site-packages"])
            .with_link("/opt/venv/lib/escape", "/etc/sensitive/lib")
            .with_dir("/opt/venv/lib/escape/site-packages", vec![]);
        let result = find_site_packages_path(&exec, "/opt/venv/lib");
        assert!(
            result.is_empty(),
            "should not follow symlink outside root to find site-packages"
        );
    }

    #[test]
    fn test_find_site_packages_walk_cycle_detection() {
        // Two symlinks resolving to the same target: the second should be
        // skipped by the visited set, preventing infinite recursion.
        let exec = MockExecutor::new()
            .with_dir("/opt/venv/lib", vec!["link1", "link2"])
            .with_dir("/opt/venv/lib/link1", vec!["subdir"])
            .with_link("/opt/venv/lib/link1", "/opt/venv/lib/shared")
            .with_dir("/opt/venv/lib/link2", vec!["subdir"])
            .with_link("/opt/venv/lib/link2", "/opt/venv/lib/shared")
            .with_dir("/opt/venv/lib/link1/subdir", vec![])
            .with_dir("/opt/venv/lib/link2/subdir", vec![]);
        let result = find_site_packages_path(&exec, "/opt/venv/lib");
        // Should complete without hanging. No site-packages found.
        assert!(
            result.is_empty(),
            "should complete without hanging when two symlinks resolve to same target"
        );
    }

    #[test]
    fn test_site_packages_symlink_outside_root_rejected() {
        // site-packages directory that is itself a symlink pointing outside
        // the scan root should be rejected by the containment guard.
        let exec = MockExecutor::new()
            .with_dir("/opt/venv/lib", vec!["site-packages"])
            .with_dir("/opt/venv/lib/site-packages", vec![])
            .with_link(
                "/opt/venv/lib/site-packages",
                "/etc/system/python/site-packages",
            );
        let result = find_site_packages_path(&exec, "/opt/venv/lib");
        assert!(
            result.is_empty(),
            "site-packages symlink pointing outside root should be rejected"
        );
    }

    #[test]
    fn test_site_packages_symlink_within_root_accepted() {
        // site-packages directory that is a symlink pointing within the scan
        // root should still be returned normally. The target's parent sorts
        // after `site-packages`, so the walk meets the link first.
        let exec = MockExecutor::new()
            .with_dir("/opt/venv/lib", vec!["site-packages", "vendored"])
            .with_dir("/opt/venv/lib/site-packages", vec![])
            .with_link(
                "/opt/venv/lib/site-packages",
                "/opt/venv/lib/vendored/site-packages",
            )
            .with_dir("/opt/venv/lib/vendored", vec!["site-packages"])
            .with_dir("/opt/venv/lib/vendored/site-packages", vec![]);
        let result = find_site_packages_path(&exec, "/opt/venv/lib");
        assert_eq!(
            result, "/opt/venv/lib/site-packages",
            "site-packages symlink pointing within root should be accepted"
        );
    }

    #[test]
    fn test_scan_dist_info_walk_skips_symlink_outside_root() {
        // Same guard applies to scan_dist_info_walk: symlink escaping the
        // venv root should not be followed.
        let exec = MockExecutor::new()
            .with_dir("/opt/venv", vec!["lib"])
            .with_dir("/opt/venv/lib", vec!["escape"])
            .with_dir("/opt/venv/lib/escape", vec!["site-packages"])
            .with_link("/opt/venv/lib/escape", "/etc/sensitive/lib")
            .with_dir(
                "/opt/venv/lib/escape/site-packages",
                vec!["requests-2.28.0.dist-info"],
            );
        let packages = scan_dist_info(&exec, "/opt/venv");
        assert!(
            packages.is_empty(),
            "should not follow symlink outside root to find dist-info dirs"
        );
    }

    #[test]
    fn walks_join_children_without_doubled_slash() {
        // A scan root of `/` (from `--scan-path /`) or with a trailing slash
        // must not produce `//home/...` children, which the executor cannot
        // resolve and which print wrongly.
        let cases: &[(&str, &str)] = &[
            ("/", "/home/bob/.env"),
            ("/home/bob/", "/home/bob/.env"),
            ("/home/bob", "/home/bob/.env"),
        ];
        for (root, expected) in cases {
            let exec = MockExecutor::new()
                .with_dir("/", vec!["home"])
                .with_dir("/home", vec!["bob"])
                .with_dir("/home/bob", vec![".env"])
                .with_dir("/home/bob/", vec![".env"]);
            let mut found = Vec::new();
            let mut visited = HashSet::new();
            find_files_matching(&exec, root, ".env", root, &mut visited, &mut |p| {
                found.push(p.to_string())
            });
            assert_eq!(found, vec![expected.to_string()], "root {root:?}");
        }

        // A repo found directly at a trailing-slash root must read
        // `/home/bob/.git/config`, not `/home/bob//.git/config`.
        let config = "[remote \"origin\"]\n\turl = https://example.com/bob/tool.git\n";
        for root in ["/home/bob/", "/home/bob"] {
            let exec = MockExecutor::new()
                .with_dir("/home/bob", vec![".git"])
                .with_dir("/home/bob/", vec![".git"])
                .with_file("/home/bob/.git/config", config);
            let mut section = NonRpmSoftwareSection::default();
            let mut hints = Vec::new();
            collect_git_repos(&exec, &mut section, &mut hints, &[root.to_string()]);
            assert_eq!(section.items.len(), 1, "root {root:?}");
            assert_eq!(
                section.items[0].git_remote, "https://example.com/bob/tool.git",
                "root {root:?}"
            );
            assert_eq!(section.items[0].path, "home/bob", "root {root:?}");
        }
    }
}
